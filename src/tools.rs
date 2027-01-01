//! Validate the whole ordered request before dispatching any local player action.
use crate::Error;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::num::NonZeroU16;

pub const MAX_STEPS: usize = 6;
mod intent;
pub use intent::prepare;

// LX ignores commas when matching a song. ASR can also insert a pause in
// the middle of a title. Only normalize for comparison, never for dispatch.
fn title_key(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '《' | '》' | ',' | '，'))
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn same_title(a: &str, b: &str) -> bool {
    let a = title_key(a);
    !a.is_empty() && a == title_key(b)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Recording {
    #[default]
    Ignore,
    Lower,
    Pause,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub enabled: bool,
    pub lxmusic: bool,
    pub port: NonZeroU16,
    pub auto_launch: bool,
    pub speak: bool,
    pub recording: Recording,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            enabled: false,
            lxmusic: false,
            port: NonZeroU16::new(23333).unwrap(),
            auto_launch: false,
            speak: true,
            recording: Recording::Ignore,
        }
    }
}

impl Preferences {
    pub fn allows_music(&self) -> bool {
        self.enabled && self.lxmusic
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeMode {
    Set,
    Increase,
    Decrease,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MusicAction {
    Play {
        name: String,
        #[serde(default)]
        singer: String,
        #[serde(default, rename = "albumName")]
        album: String,
    },
    Search {
        keywords: String,
    },
    Pause {},
    Resume {},
    Next {},
    Previous {},
    Volume {
        mode: VolumeMode,
        percent: u8,
    },
    Mute {
        enabled: bool,
    },
    Seek {
        seconds: u32,
    },
    Collect {
        enabled: bool,
    },
    Status {},
}

impl MusicAction {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Play { .. } => "点歌",
            Self::Search { .. } => "搜索",
            Self::Pause {} => "暂停",
            Self::Resume {} => "继续",
            Self::Next {} => "下一首",
            Self::Previous {} => "上一首",
            Self::Volume { .. } => "调音量",
            Self::Mute { enabled: true } => "静音",
            Self::Mute { enabled: false } => "取消静音",
            Self::Seek { .. } => "跳转",
            Self::Collect { enabled: true } => "收藏",
            Self::Collect { enabled: false } => "取消收藏",
            Self::Status {} => "查询",
        }
    }

    // Ordinary diagnostics contain no transcript or free-text arguments.
    pub(crate) fn log_choice(&self, question: &str) {
        let overlap = |value: &str| {
            if value.is_empty() {
                "omitted"
            } else if question.contains(value.trim()) {
                "present"
            } else {
                "absent"
            }
        };
        match self {
            Self::Play {
                name,
                singer,
                album,
            } => log::info!(
                "chat decision=play name_in_asr={} singer_in_asr={} album_in_asr={}",
                overlap(name),
                overlap(singer),
                overlap(album)
            ),
            Self::Search { keywords } => {
                log::info!("chat decision=search keywords_in_asr={}", overlap(keywords))
            }
            Self::Volume { mode, percent } => {
                log::info!("chat decision=volume mode={mode:?} percent={percent}")
            }
            Self::Mute { enabled } => log::info!("chat decision=mute enabled={enabled}"),
            Self::Seek { seconds } => log::info!("chat decision=seek seconds={seconds}"),
            Self::Collect { enabled } => log::info!("chat decision=collect enabled={enabled}"),
            Self::Pause {} => log::info!("chat decision=pause"),
            Self::Resume {} => log::info!("chat decision=resume"),
            Self::Next {} => log::info!("chat decision=next"),
            Self::Previous {} => log::info!("chat decision=previous"),
            Self::Status {} => log::info!("chat decision=status"),
        }
    }
}

pub(crate) fn definitions() -> Value {
    let keyword = json!({"type":"string","minLength":1,"maxLength":80});
    let boolean = json!({"type":"boolean"});
    let tools = [
        (
            "play",
            "立即播放指定歌曲。想听、点歌、找歌来听和搜索后播放都用此工具",
            json!({"name":keyword,"singer":keyword,"albumName":keyword}),
            &["name"][..],
        ),
        (
            "search",
            "仅展示搜索结果。用户想听或要求播放时必须改用 play",
            json!({"keywords":keyword}),
            &["keywords"],
        ),
        ("pause", "暂停音乐", json!({}), &[]),
        ("resume", "继续播放", json!({}), &[]),
        ("next", "下一首", json!({}), &[]),
        ("previous", "上一首", json!({}), &[]),
        (
            "volume",
            "设置或增减洛雪音量，未指定增减幅度时用 10",
            json!({
                "mode":{"type":"string","enum":["set","increase","decrease"]},
                "percent":{"type":"integer","minimum":0,"maximum":100}
            }),
            &["mode", "percent"],
        ),
        (
            "mute",
            "静音或取消静音",
            json!({"enabled":boolean}),
            &["enabled"],
        ),
        (
            "seek",
            "跳转到本曲的绝对秒数",
            json!({"seconds":{"type":"integer","minimum":0}}),
            &["seconds"],
        ),
        (
            "collect",
            "收藏或取消收藏当前歌曲",
            json!({"enabled":boolean}),
            &["enabled"],
        ),
        (
            "status",
            "查询当前歌曲、歌手、播放状态、进度、音量、静音和收藏",
            json!({}),
            &[],
        ),
    ];
    let mut functions = Vec::new();
    let mut variants = Vec::new();
    for (name, description, properties, required) in tools {
        let parameters = json!({"type":"object","properties":properties,
            "required":required,"additionalProperties":false});
        functions.push(json!({"type":"function","function":{ "name":name,
            "description":description,"parameters":parameters }}));
        variants.push(json!({"type":"object","properties":{(name):parameters},
            "required":[name],"additionalProperties":false}));
    }
    functions.push(json!({"type":"function","function":{
        "name":"sequence","description":"依次执行用户要求的多个音乐操作，按执行顺序列出全部步骤",
        "parameters":{"type":"object","required":["steps"],"additionalProperties":false,
            "properties":{"steps":{"type":"array","minItems":2,"maxItems":MAX_STEPS,
                "items":{"anyOf":variants}}}}
    }}));
    Value::Array(functions)
}

fn invalid(reason: &'static str) -> Error {
    log::warn!("chat decision=rejected reason={reason}");
    Error::InvalidResponse(match reason {
        "missing_action" => "没有识别出全部音乐操作，本次未执行。请分开说这几个动作。".into(),
        "extra_action" => "识别出了额外的音乐操作，本次未执行。".into(),
        "step_order" => "无法确认音乐操作的先后顺序，本次未执行。".into(),
        "action_conflict" => "识别出的音乐操作或参数与原话不符，本次未执行。".into(),
        "unverifiable_intermediate_step" => {
            "无法确认搜索结果或排队状态，未执行。请把搜索或排队放在最后。".into()
        }
        "search_only" => "无法确认你是否想播放，未执行。可以说“只搜索”加歌名。".into(),
        "history_unavailable" => "只能查询当前歌曲，无法查看刚才播放过的歌曲。".into(),
        "negated" => "无法确认是否要立即操作，本次未执行。暂不支持定时。".into(),
        "unclear_play_target" => "本机没能核对要播放的歌名，本次未执行。".into(),
        "artist_conflict" => "没能核对指定的歌手，本次未播放。请再说一下歌手和歌名。".into(),
        "unclear_search_target" => "搜索词与识别内容不符，请再说一次要查的歌名。".into(),
        _ => format!("音乐指令不完整或超出范围，未执行。一次最多 {MAX_STEPS} 步，请按顺序重说。"),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sequence {
    steps: Vec<MusicAction>,
}

pub(crate) fn parse_calls(choice: &Value, allowed: bool) -> Result<Vec<MusicAction>, Error> {
    if !allowed {
        return Err(invalid("disabled"));
    }
    let message = &choice["message"];
    let calls = message["tool_calls"]
        .as_array()
        .ok_or_else(|| invalid("missing_calls"))?;
    if !(1..=MAX_STEPS).contains(&calls.len()) {
        return Err(invalid("call_count"));
    }
    if choice["finish_reason"] != "tool_calls" || message["role"] != "assistant" {
        return Err(invalid("incomplete_call"));
    }
    // Providers may return individual calls. Keep wire order and reject
    // repeated call IDs instead of silently applying a relative change twice.
    let mut steps = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for call in calls {
        let id = call["id"].as_str().unwrap_or_default().trim();
        if call["type"] != "function" || id.is_empty() || !ids.insert(id) {
            return Err(invalid("invalid_or_duplicate_call_id"));
        }
        let function = &call["function"];
        let name = function["name"]
            .as_str()
            .ok_or_else(|| invalid("missing_name"))?;
        let args = function["arguments"]
            .as_str()
            .ok_or_else(|| invalid("missing_arguments"))?
            .trim();
        if name.len() > 20 || !args.starts_with('{') {
            return Err(invalid("invalid_format"));
        }
        if name == "sequence" {
            if calls.len() != 1 || args.len() > MAX_STEPS * 2048 {
                return Err(invalid("invalid_sequence"));
            }
            // Serde also accepts positional arrays for struct variants. The tool
            // schema only permits objects, including {} for no-argument actions.
            let raw =
                serde_json::from_str::<Value>(args).map_err(|_| invalid("invalid_sequence"))?;
            if !raw["steps"].as_array().is_some_and(|items| {
                items.iter().all(|item| {
                    item.as_object()
                        .is_some_and(|map| map.len() == 1 && map.values().all(Value::is_object))
                })
            }) {
                return Err(invalid("invalid_sequence"));
            }
            steps = serde_json::from_str::<Sequence>(args)
                .map_err(|_| invalid("invalid_sequence"))?
                .steps;
            if !(2..=MAX_STEPS).contains(&steps.len()) {
                return Err(invalid("call_count"));
            }
            break;
        }
        if args.len() > 2048 {
            return Err(invalid("invalid_format"));
        }
        // Deserialize the original argument object directly so duplicate fields are rejected.
        let tagged = format!("{{{}:{args}}}", json!(name));
        steps.push(
            serde_json::from_str(&tagged).map_err(|_| invalid("unknown_tool_or_bad_arguments"))?,
        );
    }
    for action in &steps {
        validate(action)?;
    }
    Ok(steps)
}

fn validate(action: &MusicAction) -> Result<(), Error> {
    let valid =
        |s: &str| !s.trim().is_empty() && s.chars().count() <= 80 && !s.contains(char::is_control);
    match action {
        MusicAction::Play {
            name,
            singer,
            album,
        } if !valid(name)
            || title_key(name).is_empty()
            || (!singer.is_empty() && !valid(singer))
            || (!album.is_empty() && !valid(album)) =>
        {
            Err(invalid("invalid_song"))
        }
        MusicAction::Search { keywords } if !valid(keywords) => Err(invalid("invalid_keywords")),
        MusicAction::Volume { percent, .. } if *percent > 100 => Err(invalid("invalid_volume")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MusicAction::*;

    fn call(id: &str, name: &str, args: &str) -> Value {
        json!({"type":"function", "id":id, "function":{"name":name,"arguments":args}})
    }

    fn parse(calls: Value) -> Result<Vec<MusicAction>, Error> {
        parse_calls(
            &json!({"finish_reason":"tool_calls","message":{"role":"assistant","tool_calls":calls}}),
            true,
        )
    }

    fn sequence(steps: Value) -> Result<Vec<MusicAction>, Error> {
        parse(json!([call(
            "1",
            "sequence",
            &json!({"steps":steps}).to_string()
        )]))
    }

    fn search() -> MusicAction {
        Search {
            keywords: "YOASOBI 群青".into(),
        }
    }
    fn play() -> MusicAction {
        Play {
            name: "群青".into(),
            singer: "YOASOBI".into(),
            album: String::new(),
        }
    }

    #[test]
    fn ordered_calls_share_schema_and_preserve_relative_changes() {
        let schema = definitions();
        let sequence_schema = &schema[11]["function"]["parameters"]["properties"]["steps"];
        assert_eq!(sequence_schema["maxItems"], MAX_STEPS);
        for (i, variant) in sequence_schema["items"]["anyOf"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let name = schema[i]["function"]["name"].as_str().unwrap();
            assert_eq!(
                variant["properties"][name],
                schema[i]["function"]["parameters"]
            );
        }
        let steps = parse(json!([
            call("1", "next", "{}"),
            call("2", "volume", r#"{"mode":"decrease","percent":10}"#),
            call("3", "status", "{}")
        ]))
        .unwrap();
        let plan = prepare("先下一首，再调低一点音量，然后告诉我谁唱的。", steps).unwrap();
        assert!(matches!(
            plan.as_slice(),
            [
                Next {},
                Volume {
                    mode: VolumeMode::Decrease,
                    percent: 10
                },
                Status {}
            ]
        ));
    }

    #[test]
    fn sequence_rejects_entire_plan_with_bad_step_or_envelope() {
        for bad in [
            json!([]),
            json!([{"pause":{}}]),
            json!([{"next":{}},{"unknown":{}}]),
            json!([{"next":{}},{"volume":{"mode":"set","percent":101}}]),
            json!([{"next":{}},{"pause":{"unexpected":1}}]),
            json!([{"next":{}},{"pause":[]}]),
            json!([{"next":{}},{"volume":["set",25]}]),
            json!([{"next":{}},{"pause":{},"resume":{}}]),
            json!([{"next":{}},{"play":{"name":"\n"}}]),
            json!([{"next":{}},{"sequence":{"steps":[]}}]),
            json!([{"pause":{}},{"seek":{"seconds":-1}}]),
            json!(vec![json!({"next":{}}); MAX_STEPS + 1]),
        ] {
            assert!(sequence(bad).is_err());
        }
        assert!(sequence(json!(vec![json!({"next":{}}); MAX_STEPS])).is_ok());
        assert!(
            parse(json!([
                call("1", "next", "{}"),
                call("2", "seek", r#"{"seconds":3,"seconds":4}"#)
            ]))
            .is_err()
        );
        assert!(
            parse(json!([
                call("1", "pause", "{}"),
                call("2", "sequence", r#"{"steps":[{"next":{}},{"resume":{}}]}"#)
            ]))
            .is_err()
        );
        assert!(parse(json!([call("1", "pause", "{}"), call("1", "next", "{}")])).is_err());
    }

    #[test]
    fn explicit_song_request_repairs_search_in_single_and_compound_prompts() {
        for question in [
            "帮我播放日本那个叫群青的音乐。",
            "帮我放一首叫群青的日本音乐吧。",
            "我想听《群青》",
            "播放一首日本歌，叫群青。",
        ] {
            assert!(
                matches!(&prepare(question, vec![search()]).unwrap()[0], Play { name,singer,.. } if name == "群青" && (singer=="YOASOBI") == question.contains("日本"))
            );
        }
        let steps = sequence(json!([
            {"volume":{"mode":"set","percent":30}},
            {"search":{"keywords":"日本 群青"}},
            {"collect":{"enabled":true}}
        ]))
        .unwrap();
        let plan = prepare(
            "先把音量调到三成，再帮我播放日本那个叫群青的音乐，最后收藏它。",
            steps,
        )
        .unwrap();
        assert!(
            matches!(plan.as_slice(), [Volume {mode:VolumeMode::Set,percent:30}, Play {name,singer,..}, Collect {enabled:true}] if name=="群青" && singer.is_empty())
        );
        let plan = prepare("先搜索群青，再播放它。", vec![search(), Resume {}]).unwrap();
        assert!(matches!(plan.as_slice(), [Play {name,..}] if name=="群青"));
        let noisy = Play {
            name: "YOASOBI 群青".into(),
            singer: String::new(),
            album: String::new(),
        };
        let plan = prepare("帮我播放日本那个叫群青的音乐", vec![noisy]).unwrap();
        assert!(
            matches!(plan.as_slice(), [Play {name,singer,..}] if name=="群青" && singer=="YOASOBI")
        );
    }

    #[test]
    fn simple_search_and_negations_never_upgrade_to_playback() {
        for text in ["只搜索群青，不要播放", "搜索日本那个叫群青的音乐"] {
            let plan = prepare(text, vec![search()]).unwrap();
            assert!(matches!(plan.as_slice(), [Search { .. }]));
            assert!(prepare(text, vec![play()]).is_err());
        }
        for text in [
            "别播放群青",
            "如果我说播放群青呢？",
            "“播放群青”是什么指令？",
            "不要播放群青",
            "假如播放群青",
            "5分钟后播放群青",
        ] {
            assert!(prepare(text, vec![search()]).is_err());
            assert!(prepare(text, vec![play()]).is_err());
        }
        assert!(prepare("先搜索结果第一首，再播放它", vec![search(), Resume {}]).is_err());
    }

    #[test]
    fn only_repairs_unique_matches_including_repeated_volume_steps() {
        let plan = prepare("先暂停再播放群青", vec![play(), Pause {}]).unwrap();
        assert!(matches!(plan.as_slice(), [Pause {}, Play { .. }]));
        let plan = prepare(
            "先把音量调到三成，再调高10%，然后调到20",
            vec![
                Volume {
                    mode: VolumeMode::Set,
                    percent: 20,
                },
                Volume {
                    mode: VolumeMode::Set,
                    percent: 30,
                },
                Volume {
                    mode: VolumeMode::Increase,
                    percent: 10,
                },
            ],
        )
        .unwrap();
        assert!(matches!(
            plan.as_slice(),
            [
                Volume { percent: 30, .. },
                Volume {
                    percent: 10,
                    mode: VolumeMode::Increase
                },
                Volume { percent: 20, .. }
            ]
        ));
        assert!(
            prepare(
                "先下一首再调低10%",
                vec![
                    Next {},
                    Volume {
                        mode: VolumeMode::Increase,
                        percent: 10
                    }
                ]
            )
            .is_err()
        );
        assert!(
            prepare(
                "先暂停再下一首然后再暂停",
                vec![Next {}, Pause {}, Pause {}]
            )
            .is_err()
        );
    }

    #[test]
    fn rejects_missing_extra_and_unconfirmable_steps() {
        assert!(prepare("先播放群青，然后收藏", vec![play()]).is_err());
        assert!(prepare("播放群青。", vec![play(), Pause {}]).is_err());
        assert!(prepare("先播放别的再收藏", vec![play(), Collect { enabled: true }]).is_err());
        assert!(
            prepare(
                "先播放群青再放群青然后收藏",
                vec![play(), play(), Collect { enabled: true }]
            )
            .is_err()
        );
        assert!(
            prepare(
                "先搜索群青，再收藏",
                vec![search(), Collect { enabled: true }]
            )
            .is_err()
        );
        assert!(prepare("先放《最后一首歌》再暂停", vec![play(), Pause {}]).is_err());
    }

    #[test]
    fn a_pause_in_speech_or_opening_the_player_is_not_an_extra_action() {
        for text in [
            "打开洛雪音乐，播放群青。",
            "先打开音乐播放器，然后帮我播放群青。",
            "先帮我打开音乐软件，然后帮我播放日本那个叫群青的音乐。",
            "那个，给我播放一下群青。",
            "你好。请帮我放《群青》！",
            "我想听一首日本歌，帮我播放群青。",
            "先搜索一下群青，然后播放群青。",
            "在洛雪音乐里面，帮我搜一下群青，再播放一下。",
            "先搜一首歌叫群青，然后把这首歌给我播放出来。",
            "搜索群青，然后播放这首音乐。",
        ] {
            let plan = prepare(text, vec![play()]).unwrap_or_else(|e| panic!("{text} {e:?}"));
            assert!(matches!(plan.as_slice(), [Play {name,..}] if name=="群青"));
        }
    }

    #[test]
    fn title_only_play_ignores_model_added_artist_and_album() {
        for text in [
            "先搜索群青，再播放它。",
            "搜索一下群青然后播放",
            "在洛雪里，帮我播放群青。",
        ] {
            let steps = sequence(json!([{"search":{"keywords":"群青"}},{"play":{"name":"群青","singer":"猜测","albumName":"猜测"}}])).unwrap();
            let actions = if text.starts_with('在') {
                vec![play()]
            } else {
                steps
            };
            let plan = prepare(text, actions).unwrap();
            assert!(
                matches!(plan.as_slice(),[Play{name,singer,album}] if name=="群青" && singer.is_empty() && album.is_empty())
            );
        }
        for text in [
            "播放yoasobi的群青",
            "先搜索 YOASOBI 群青，再播放它",
            "播放日本那个叫群青的音乐",
        ] {
            let plan = prepare(text, vec![play()]).unwrap();
            assert!(matches!(plan.as_slice(),[Play{singer,..}] if singer=="YOASOBI"));
        }
    }

    #[test]
    fn model_steps_survive_context_and_missing_punctuation() {
        for text in [
            "打开洛雪音乐，然后音量调到三成，再播放群青，最后收藏。",
            "先把音量调到三成放群青然后收藏一下",
            "在音乐软件里，把音量调到三成，然后播放群青，最后收藏它。",
        ] {
            let steps = vec![
                Volume {
                    mode: VolumeMode::Set,
                    percent: 30,
                },
                play(),
                Collect { enabled: true },
            ];
            let plan = prepare(text, steps).unwrap_or_else(|e| panic!("{text} {e:?}"));
            assert!(matches!(
                plan.as_slice(),
                [
                    Volume { percent: 30, .. },
                    Play { .. },
                    Collect { enabled: true }
                ]
            ));
        }
    }

    #[test]
    fn context_never_hides_explicit_conflicts_or_missing_actions() {
        for text in [
            "打开洛雪，先播放群青，再收藏它。",
            "打开音乐软件，然后暂停，再播放群青。",
            "那个，我想听群青，再放晴天。",
            "先搜索晴天，再播放群青。",
            "先搜索群青，再播放第一首。",
            "打开洛雪音乐，只搜索群青，不要播放。",
            "那个，别播放群青。",
            "打开洛雪，先静音，然后播放群青。",
        ] {
            assert!(prepare(text, vec![play()]).is_err(), "{text}");
        }
        assert!(prepare("打开洛雪音乐，播放群青。", vec![Pause {}, play()]).is_err());
    }

    #[test]
    fn respects_song_names_and_combined_ordering_words() {
        let song = Play {
            name: "最后一首歌".into(),
            singer: String::new(),
            album: String::new(),
        };
        assert!(prepare("先放《最后一首歌》然后再暂停", vec![song, Pause {}]).is_ok());
        assert!(
            prepare(
                "先播放下一首，再收藏这首歌",
                vec![Next {}, Collect { enabled: true }]
            )
            .is_ok()
        );
        let steps = vec![search(), Resume {}, Collect { enabled: true }];
        let plan = prepare("搜索群青并播放它，然后再收藏。", steps).unwrap();
        assert!(matches!(plan.as_slice(), [Play{name,..},Collect{enabled:true}] if name=="群青"));
        let steps = vec![
            Pause {},
            Next {},
            Previous {},
            Resume {},
            Mute { enabled: true },
            Mute { enabled: false },
        ];
        assert_eq!(
            prepare(
                "先暂停，再下一首，然后上一首，接着继续播放，再静音，最后取消静音。",
                steps
            )
            .unwrap()
            .len(),
            MAX_STEPS
        );
    }

    fn title(name: &str) -> MusicAction {
        Play {
            name: name.into(),
            singer: String::new(),
            album: String::new(),
        }
    }

    #[test]
    fn search_then_listen_accepts_natural_wording_and_asr_punctuation() {
        for question in [
            "帮我搜索明天你好然后播放",
            "帮我搜索《明天，你好》，然后把它播放出来。",
            "帮我在洛雪音乐里搜索明天你好然后播放",
            "你能帮我搜一下明天你好然后播放吗？",
            "搜索明天你好，搜到后播放",
            "搜索明天你好然后把它放给我听",
            "找一下明天你好，找到以后再播放这首歌。",
            "查找明天你好，接着放给我听。",
            "先搜明天你好，再播放《明天，你好》。",
        ] {
            let search = || Search {
                keywords: "明天你好".into(),
            };
            for steps in [
                vec![title("明天你好")],
                vec![title("明天，你好")],
                vec![search()],
                vec![search(), Resume {}],
                vec![search(), title("明天你好")],
            ] {
                let plan = prepare(question, steps).unwrap_or_else(|e| panic!("{question} {e:?}"));
                assert!(
                    matches!(plan.as_slice(), [Play { name, singer, album }]
                    if matches!(name.as_str(), "明天你好" | "明天，你好")
                        && singer.is_empty() && album.is_empty()),
                    "{question} {plan:?}"
                );
            }
        }
    }

    #[test]
    fn model_plan_keeps_actions_around_a_single_song_request() {
        let question = "帮我搜一下明天你好，搜到之后放给我听，然后收藏这首歌。";
        let steps =
            sequence(json!([{"play":{"name":"明天你好"}},{"collect":{"enabled":true}}])).unwrap();
        let plan = prepare(question, steps).unwrap();
        assert!(
            matches!(plan.as_slice(), [Play { name, .. }, Collect {enabled:true}] if name=="明天你好")
        );
        assert!(prepare(question, vec![title("明天你好")]).is_err());
        assert!(prepare("播放《不想听》", vec![title("不想听")]).is_ok());
        assert!(prepare("播放然后呢再暂停", vec![title("然后呢"), Pause {}]).is_ok());
        assert!(prepare("帮我搜索如果爱然后播放", vec![title("如果爱")]).is_ok());
        assert!(prepare("播放音乐", vec![Resume {}]).is_ok());
        assert!(
            prepare(
                "播放牛奶咖啡的《明天你好》",
                vec![Play {
                    name: "明天，你好".into(),
                    singer: "牛奶咖啡".into(),
                    album: String::new()
                }]
            )
            .is_ok()
        );
    }

    #[test]
    fn ambiguous_or_unrequested_playback_is_never_dispatched() {
        for question in [
            "只找一下明天你好",
            "查找明天你好",
            "在洛雪音乐里只搜索明天你好，不要播放",
            "我没让你播放明天你好",
            "我想知道怎么播放明天你好",
            "给我解释一下播放明天你好这句话",
            "等我回家就播放明天你好",
            "帮我搜明天你好然后播放第二首",
            "搜索明天你好，接着播放别的歌",
            "播放明天你好，三分钟后暂停",
        ] {
            assert!(
                prepare(question, vec![title("明天你好")]).is_err(),
                "{question}"
            );
        }
        let request = "帮我搜索明天你好然后播放";
        assert!(prepare(request, vec![title("明天")]).is_err());
        assert!(prepare(request, vec![Resume {}]).is_err());
        assert!(prepare("明天天气怎么样", vec![Pause {}]).is_err());
        assert!(
            prepare(
                "只搜索明天你好，别放",
                vec![Search {
                    keywords: "晴天".into()
                }]
            )
            .is_err()
        );
        let only = prepare(
            "只搜索明天你好，别放",
            vec![Search {
                keywords: "明天，你好".into(),
            }],
        )
        .unwrap();
        assert!(matches!(only.as_slice(), [Search { .. }]));
    }

    #[test]
    fn values_and_order_must_agree_even_without_commas() {
        let louder = || Volume {
            mode: VolumeMode::Increase,
            percent: 80,
        };
        let softer = || Volume {
            mode: VolumeMode::Decrease,
            percent: 10,
        };
        assert!(prepare("帮我把声音调低10%", vec![louder()]).is_err());
        assert!(prepare("帮我跳到30秒", vec![Seek { seconds: 150 }]).is_err());
        assert!(prepare("帮我跳到一分半", vec![Seek { seconds: 90 }]).is_ok());
        for question in ["跳到一分三十秒", "快进到1分30秒", "跳转到1:30"] {
            assert!(prepare(question, vec![Seek { seconds: 90 }]).is_ok());
            assert!(prepare(question, vec![Seek { seconds: 30 }]).is_err());
        }
        assert!(prepare("快进30秒", vec![Seek { seconds: 30 }]).is_err());
        for question in ["把音量调到三成", "声音调到百分之三十", "音量设为30%"]
        {
            let set = |percent| Volume {
                mode: VolumeMode::Set,
                percent,
            };
            assert!(prepare(question, vec![set(30)]).is_ok());
            assert!(prepare(question, vec![set(80)]).is_err());
        }
        let request = "先把音量调小10%播放明天你好";
        assert!(prepare(request, vec![title("明天你好"), louder()]).is_err());
        assert!(prepare(request, vec![louder(), title("明天你好")]).is_err());
        assert!(prepare(request, vec![softer(), title("明天你好")]).is_ok());
    }
}
