//! One question, one short answer, one synthesis request.
use crate::{Error, check_status, client, read_body, request_response, send, tools, validate_key};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const DEFAULT_PROMPT: &str = include_str!("../prompts/chat.txt");
pub const SAMPLE_RATE: u32 = 24_000;
const REPLY_LIMIT: usize = 50;
const MAX_PCM_BYTES: usize = SAMPLE_RATE as usize * 2 * 120;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Voice {
    #[default]
    Stella,
    Tide,
}

fn question_body(question: &str, prompt: &str, style: &str, prefs: tools::Preferences) -> Value {
    let mut system = prompt.trim().to_owned();
    if !style.trim().is_empty() {
        system.push_str("\n回答的风格或性格偏好：");
        system.push_str(style.trim());
    }
    let music = prefs.allows_music();
    if music {
        system.push('\n');
        system.push_str(include_str!("../prompts/tools.txt").trim());
    }
    let mut body = json!({
        "model": "deepseek-flash",
        "thinking": {"type": "disabled"},
        "max_tokens": if music { 1024 } else { 64 },
        "stream": false,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": question}
        ]
    });
    if music {
        body["tools"] = tools::definitions();
        body["tool_choice"] = json!("auto");
    }
    body
}

pub enum Answer {
    Text(Reply),
    Music(Vec<tools::MusicAction>),
}

impl Answer {
    fn parse(bytes: &[u8], allowed: bool) -> Result<Self, Error> {
        let invalid = || Error::InvalidResponse("没有收到完整回答，请重新提问。".into());
        let result: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        let [choice] = result["choices"].as_array().ok_or_else(invalid)?.as_slice() else {
            return Err(invalid());
        };
        let calls = &choice["message"]["tool_calls"];
        let finish = choice["finish_reason"]
            .as_str()
            .filter(|s| matches!(*s, "stop" | "length" | "tool_calls" | "content_filter"))
            .unwrap_or("other");
        log::info!(
            "chat model_response finish={finish} tool_calls={}",
            calls.as_array().map_or(0, Vec::len)
        );
        if choice["finish_reason"] == "tool_calls"
            || !(calls.is_null() || calls.as_array().is_some_and(Vec::is_empty))
        {
            return tools::parse_calls(choice, allowed).map(Self::Music);
        }
        Reply::from_choice(choice).map(Self::Text)
    }
}

// Only this type can reach synthesis. Never split an overlong answer into more calls.
#[derive(Debug, PartialEq, Eq)]
pub struct Reply(String);

impl Reply {
    pub fn text(&self) -> &str {
        &self.0
    }

    pub fn feedback(text: &str) -> Self {
        Self(
            text.chars()
                .filter(|c| !c.is_control())
                .take(REPLY_LIMIT)
                .collect(),
        )
    }

    #[cfg(test)]
    fn parse(bytes: &[u8]) -> Result<Self, Error> {
        match Answer::parse(bytes, false)? {
            Answer::Text(reply) => Ok(reply),
            Answer::Music(_) => unreachable!(),
        }
    }

    fn from_choice(choice: &Value) -> Result<Self, Error> {
        let invalid = || Error::InvalidResponse("没有收到可朗读的回答，请重新提问。".into());
        let cut = match choice["finish_reason"].as_str() {
            Some("stop") => false,
            Some("length") => true,
            _ => return Err(invalid()),
        };
        let raw = choice["message"]["content"].as_str().ok_or_else(invalid)?;
        if raw.contains('\0') {
            return Err(invalid());
        }
        let plain = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut chars = plain.chars().filter(|c| !matches!(c, '*' | '`' | '#'));
        let mut text: String = chars.by_ref().take(REPLY_LIMIT).collect();
        if cut || chars.next().is_some() {
            if let Some((index, mark)) = text
                .rmatch_indices(['。', '！', '？', '!', '?', '…'])
                .next()
            {
                text.truncate(index + mark.len());
            } else if cut && text.chars().count() < REPLY_LIMIT {
                // A token cap can leave a short fragment that changes the meaning.
                return Err(invalid());
            }
        }
        if !text.chars().any(char::is_alphanumeric) {
            return Err(invalid());
        }
        Ok(Self(text.trim().to_owned()))
    }

    fn synthesis_body(&self, voice: Voice) -> Value {
        json!({"text": self.text(), "voice_id": voice, "format": "pcm", "filter_markdown": true})
    }
}

pub async fn answer(
    key: &str,
    question: &str,
    prompt: &str,
    style: &str,
    prefs: tools::Preferences,
) -> Result<Answer, Error> {
    validate_key(key)?;
    if question.trim().is_empty() {
        return Err(Error::InvalidResponse("没有听清，请再说一次。".into()));
    }
    let body = question_body(question, prompt, style, prefs);
    let request = client(45)?
        .post("https://api.deepseek.com/chat/completions")
        .bearer_auth(key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_string());
    log::info!(
        "chat music_allowed={} custom_prompt={} custom_style={}",
        prefs.allows_music(),
        prompt != DEFAULT_PROMPT,
        !style.trim().is_empty()
    );
    let answer = Answer::parse(&send("chat", request).await?, prefs.allows_music())?;
    match &answer {
        Answer::Text(_) => log::info!("chat decision=text"),
        Answer::Music(steps) => {
            for (index, step) in steps.iter().enumerate() {
                log::info!("chat model_step={}/{}", index + 1, steps.len());
                step.log_choice(question);
            }
        }
    }
    Ok(answer)
}

pub async fn synthesize(key: &str, reply: &Reply, voice: Voice) -> Result<Vec<i16>, Error> {
    validate_key(key)?;
    let request = client(45)?
        .post("https://api.deepseek.com/v1/tools/tts")
        .bearer_auth(key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(reply.synthesis_body(voice).to_string());
    let response = request_response("tts", request).await?;
    check_status(response.status().as_u16())?;
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mime = content_type.split(';').next().unwrap_or_default().trim();
    if !matches!(
        mime,
        "audio/pcm"
            | "audio/x-pcm"
            | "audio/raw"
            | "audio/l16"
            | "application/pcm"
            | "application/octet-stream"
            | "binary/octet-stream"
    ) {
        return Err(Error::InvalidResponse("语音合成没有返回音频。".into()));
    }
    decode_pcm(&read_body(response, MAX_PCM_BYTES).await?)
}

fn decode_pcm(bytes: &[u8]) -> Result<Vec<i16>, Error> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) || bytes.starts_with(b"RIFF") {
        return Err(Error::InvalidResponse("语音数据不完整。".into()));
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_log_reports_decisions_without_transcripts_or_untrusted_fields() {
        use std::sync::Mutex;
        struct Events(Mutex<Vec<String>>);
        impl log::Log for Events {
            fn enabled(&self, _: &log::Metadata<'_>) -> bool {
                true
            }
            fn log(&self, record: &log::Record<'_>) {
                self.0.lock().unwrap().push(record.args().to_string());
            }
            fn flush(&self) {}
        }
        static EVENTS: Events = Events(Mutex::new(Vec::new()));
        log::set_logger(&EVENTS).unwrap();
        log::set_max_level(log::LevelFilter::Info);
        let call = json!({"type":"function", "id":"private-id", "function":{
            "name":"play", "arguments":json!({"name":"private-title","singer":"private-singer"}).to_string()
        }});
        let mut response = json!({"choices":[{"finish_reason":"tool_calls",
            "message":{"role":"assistant","tool_calls":[call]}}]});
        let parse = |value: &Value, allowed| Answer::parse(value.to_string().as_bytes(), allowed);
        let Answer::Music(action) = parse(&response, true).unwrap() else {
            panic!()
        };
        action[0].log_choice("private-question private-title");
        assert!(parse(&response, false).is_err());
        response["choices"][0]["message"]["tool_calls"] = json!([call, call]);
        assert!(parse(&response, true).is_err());
        response["choices"][0]["finish_reason"] = json!("private-unknown");
        response["choices"][0]["message"]["tool_calls"] = json!([call]);
        assert!(parse(&response, true).is_err());
        let log = EVENTS.0.lock().unwrap().join("\n");
        assert!(log.contains(
            "decision=play name_in_asr=present singer_in_asr=absent album_in_asr=omitted"
        ));
        assert!(log.contains("decision=rejected reason=disabled"));
        assert!(log.contains("decision=rejected reason=invalid_or_duplicate_call_id"));
        assert!(log.contains("decision=rejected reason=incomplete_call"));
        assert!(!log.contains("private-"));
    }

    fn reply(reason: &str, text: &str) -> Result<Reply, Error> {
        Reply::parse(
            json!({"choices":[{"finish_reason":reason,"message":{
                "content":text,"reasoning_content":"不要朗读思考过程"
            }}]})
            .to_string()
            .as_bytes(),
        )
    }

    #[test]
    fn sequence_is_only_available_with_both_permissions() {
        for enabled in [false, true] {
            for lxmusic in [false, true] {
                let prefs = tools::Preferences {
                    enabled,
                    lxmusic,
                    ..Default::default()
                };
                let body = question_body("先暂停再静音", DEFAULT_PROMPT, "", prefs);
                let allowed = enabled && lxmusic;
                assert_eq!(body.get("tools").is_some(), allowed);
                assert_eq!(body.get("tool_choice").is_some(), allowed);
                assert_eq!(
                    body["messages"][0]["content"]
                        .as_str()
                        .unwrap()
                        .contains("sequence"),
                    allowed
                );
                assert_eq!(body["max_tokens"], if allowed { 1024 } else { 64 });
                if allowed {
                    assert_eq!(body["tools"], tools::definitions());
                }
            }
        }
    }

    #[test]
    fn transcribed_request_round_trips_through_the_music_tool_boundary() {
        use tools::MusicAction::*;
        let prefs = tools::Preferences {
            enabled: true,
            lxmusic: true,
            ..Default::default()
        };
        for (question, tool, arguments) in [
            (
                "帮我搜索明天你好然后播放",
                "play",
                json!({"name": "明天你好"}),
            ),
            (
                "帮我搜一下明天你好，搜到之后放给我听，然后收藏这首歌。",
                "sequence",
                json!({"steps": [{"play":{"name":"明天你好"}},{"collect":{"enabled":true}}]}),
            ),
        ] {
            let transcript =
                crate::parse_response(json!({"text": question}).to_string().as_bytes()).unwrap();
            let body = question_body(&transcript, DEFAULT_PROMPT, "", prefs);
            assert_eq!(
                body["messages"][1],
                json!({"role":"user","content": question})
            );
            assert_eq!(body["tool_choice"], "auto");
            let response = json!({"choices":[{"finish_reason":"tool_calls",
                "message":{"role":"assistant","tool_calls":[{"type":"function","id":"call_1",
                    "function":{"name":tool,"arguments":arguments.to_string()}}]}}]});
            let Answer::Music(steps) =
                Answer::parse(response.to_string().as_bytes(), true).unwrap()
            else {
                panic!("expected a tool call");
            };
            let plan = tools::prepare(&transcript, steps).unwrap();
            assert!(matches!(&plan[0], Play { name, singer, album }
                if name == "明天你好" && singer.is_empty() && album.is_empty()));
            if tool == "play" {
                assert_eq!(plan.len(), 1);
            } else {
                assert!(matches!(&plan[1..], [Collect { enabled: true }]));
            }
        }
    }

    #[test]
    fn style_only_goes_to_chat_and_voice_only_to_synthesis() {
        let body = question_body("早上好", DEFAULT_PROMPT, "有点幽默", Default::default());
        assert_eq!(body["messages"].as_array().unwrap().len(), 2);
        assert_eq!(body["messages"][1]["content"], "早上好");
        assert!(
            body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("有点幽默")
        );
        assert_eq!(body["max_tokens"], 64);
        assert_eq!(body["thinking"]["type"], "disabled");
        assert_eq!(
            question_body("问题", "自定义提示词", "  ", Default::default())["messages"][0]["content"],
            "自定义提示词"
        );
        let answer = reply("stop", "**早安！**").unwrap();
        for (voice, id) in [(Voice::Stella, "stella"), (Voice::Tide, "tide")] {
            assert_eq!(
                answer.synthesis_body(voice),
                json!({
                    "voice_id":id, "text":"早安！","format":"pcm", "filter_markdown":true
                })
            );
        }
    }

    #[test]
    fn bounds_real_synthesis_input_even_when_model_ignores_prompt() {
        for n in [1, 49, 50, 51, 1000] {
            let text = "好".repeat(n);
            let r = reply("stop", &text).unwrap();
            assert_eq!(
                r.synthesis_body(Voice::Tide)["text"],
                "好".repeat(n.min(50))
            );
        }
        let long = format!("收到。还有一个问题？{}", "字".repeat(70));
        for reason in ["stop", "length"] {
            assert_eq!(reply(reason, &long).unwrap().text(), "收到。还有一个问题？");
        }
        let mixed = format!("你好🙂,  {}", "a".repeat(80));
        assert_eq!(reply("stop", &mixed).unwrap().text().chars().count(), 50);
        assert_eq!(reply("length", "第一句。未完").unwrap().text(), "第一句。");
        assert!(reply("length", "没说完").is_err());
        assert!(reply("content_filter", "不可用").is_err());
        for blank in ["", "   ", "###", "a\0b"] {
            assert!(reply("stop", blank).is_err());
        }
        assert!(Reply::parse(b"{}").is_err());
    }

    #[test]
    fn pcm_must_be_whole_little_endian_samples() {
        assert_eq!(decode_pcm(&[1, 0, 255, 255]).unwrap(), [1, -1]);
        for input in [&[][..], &[1], b"RIFF"] {
            assert!(decode_pcm(input).is_err());
        }
    }
}
