//! One question, one short answer, one synthesis request.
use crate::{Error, check_status, client, read_body, request_response, send, validate_key};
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

fn question_body(question: &str, prompt: &str, style: &str) -> Value {
    let mut system = prompt.trim().to_owned();
    if !style.trim().is_empty() {
        system.push_str("\n回答的风格或性格偏好：");
        system.push_str(style.trim());
    }
    json!({
        "model": "deepseek-flash",
        "thinking": {"type": "disabled"},
        "max_tokens": 64,
        "stream": false,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": question}
        ]
    })
}

// Only this type can reach synthesis. Never split an overlong answer into more calls.
#[derive(Debug, PartialEq, Eq)]
pub struct Reply(String);

impl Reply {
    pub fn text(&self) -> &str {
        &self.0
    }

    fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let invalid = || Error::InvalidResponse("没有收到可朗读的回答，请重新提问。".into());
        let result: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        let choice = &result["choices"][0];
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

pub async fn answer(key: &str, question: &str, prompt: &str, style: &str) -> Result<Reply, Error> {
    validate_key(key)?;
    if question.trim().is_empty() {
        return Err(Error::InvalidResponse("没有听清，请再说一次。".into()));
    }
    let request = client(45)?
        .post("https://api.deepseek.com/chat/completions")
        .bearer_auth(key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(question_body(question, prompt, style).to_string());
    Reply::parse(&send(request).await?)
}

pub async fn synthesize(key: &str, reply: &Reply, voice: Voice) -> Result<Vec<i16>, Error> {
    validate_key(key)?;
    let request = client(45)?
        .post("https://api.deepseek.com/v1/tools/tts")
        .bearer_auth(key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(reply.synthesis_body(voice).to_string());
    let response = request_response(request).await?;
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
    fn style_only_goes_to_chat_and_voice_only_to_synthesis() {
        let body = question_body("早上好", DEFAULT_PROMPT, "有点幽默");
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
            question_body("问题", "自定义提示词", "  ")["messages"][0]["content"],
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
