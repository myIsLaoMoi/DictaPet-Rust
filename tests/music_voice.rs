//! Run only the local validation stage. The model may propose the wrong
//! action even for a question or a sentence that explicitly forbids it.
use dictapet_rust::tools::{MusicAction, MusicAction::*, prepare};
use serde_json::json;

fn song(name: &str) -> MusicAction {
    Play {
        name: name.into(),
        singer: String::new(),
        album: String::new(),
    }
}

#[test]
fn shared_song_can_follow_or_precede_the_two_verbs() {
    for question in [
        "帮我搜索并播放明天你好",
        "帮我搜索明天你好，然后直接播放",
        "帮我在洛雪音乐软件里搜索明天你好，然后播放",
        "帮我搜索“明天你好”，然后播放",
        "帮我查找并播放《明天，你好》",
        "搜索明天你好播放一下吧",
        "搜下明天你好然后播放",
        "搜一下明天你好，找到了就放给我听",
        "搜索明天你好，搜出来以后再播放它",
        "请帮我把明天你好搜出来然后播放",
        "请把明天你好这首歌放出来",
    ] {
        let plan = prepare(question, vec![song("明天你好")])
            .unwrap_or_else(|e| panic!("{question} {e:?}"));
        assert!(matches!(plan.as_slice(), [Play { name, .. }] if name == "明天你好"));
        assert!(prepare(question, vec![song("明天")]).is_err(), "{question}");
    }
}

#[test]
fn search_only_and_negated_playback_survive_plan_correction() {
    let search = || Search {
        keywords: "明天你好".into(),
    };
    for text in [
        "先搜索《明天你好》，不要播放，然后播放",
        "搜索《明天你好》，先别播放，再播放它",
        "搜索《明天你好》，不用播放，然后播放它",
    ] {
        for steps in [
            vec![search()],
            vec![song("明天你好")],
            vec![search(), Resume {}],
            vec![search(), song("明天你好")],
        ] {
            assert!(prepare(text, steps).is_err(), "{text}");
        }
    }
    let plan = prepare("先暂停，再只搜明天你好，不要播放", vec![Pause {}, search()]).unwrap();
    assert!(matches!(plan.as_slice(), [Pause {}, Search { .. }]));
}

#[test]
fn a_quoted_title_cannot_be_split_to_authorize_an_extra_step() {
    assert!(prepare("《暂停键》这首歌好听", vec![Pause {}]).is_err());
    assert!(prepare("把《收藏》放出来", vec![Collect { enabled: true }]).is_err());
    assert!(prepare("把《收藏》放出来", vec![song("收藏")]).is_ok());
    for (title, extra) in [
        ("明天你好暂停键", Pause {}),
        ("明天你好收藏版", Collect { enabled: true }),
        ("明天你好下一首", Next {}),
        ("明天你好静音", Mute { enabled: true }),
    ] {
        let question = format!("播放《{title}》");
        assert!(prepare(&question, vec![song(title)]).is_ok());
        assert!(prepare(&question, vec![song("明天你好"), extra]).is_err());
    }
    for text in [
        "播放《明天你好》后收藏",
        "播放《明天你好》暂停",
        "播放《明天你好》之前请先暂停",
    ] {
        assert!(prepare(text, vec![song("明天你好")]).is_err());
    }
    let text = "播放《暂停键》收藏";
    let plan = prepare(text, vec![song("暂停键"), Collect { enabled: true }]).unwrap();
    assert!(matches!(
        plan.as_slice(),
        [Play { .. }, Collect { enabled: true }]
    ));
}

#[test]
fn words_inside_the_title_are_not_an_artist_or_album_request() {
    let proposed = Play {
        name: "明天你好".into(),
        singer: "明天".into(),
        album: "明天，你好".into(),
    };
    let plan = prepare("搜明天你好然后播放", vec![proposed]).unwrap();
    assert!(
        matches!(plan.as_slice(), [Play { singer, album, .. }] if singer.is_empty() && album.is_empty())
    );
}

#[test]
fn a_possessive_in_the_title_does_not_license_dropping_the_first_half() {
    for (full, partial) in [
        ("我和我的祖国", "祖国"),
        ("爱的供养", "供养"),
        ("最美的期待", "期待"),
        ("你不知道的事", "事"),
    ] {
        let question = format!("帮我播放{full}");
        assert!(prepare(&question, vec![song(full)]).is_ok());
        assert!(prepare(&question, vec![song(partial)]).is_err());
    }
}

#[test]
fn a_status_question_is_not_permission_to_change_the_player() {
    let error = prepare("刚才播放的是什么歌", vec![Status {}]).unwrap_err();
    assert!(error.user_message().contains("只能查询当前歌曲"));
    for (text, action) in [
        ("现在暂停了吗", Pause {}),
        ("当前是静音状态吗", Mute { enabled: true }),
        ("这首歌已经收藏了吗", Collect { enabled: true }),
        ("正在播放什么歌", Resume {}),
        ("现在是暂停还是播放", Pause {}),
    ] {
        assert!(prepare(text, vec![Status {}]).is_ok(), "{text}");
        assert!(prepare(text, vec![action]).is_err(), "{text}");
    }
}

#[test]
fn titles_do_not_turn_into_commands_questions_or_time_markers() {
    for name in [
        "明天，你好",
        "晴天",
        "再飞行",
        "下一站天后",
        "怎么了",
        "不想听",
        "然后呢",
        "我喜欢你",
        "最后一首歌",
        "暂停键",
        "Love Story",
    ] {
        let proposed = || {
            vec![Play {
                name: name.to_owned(),
                singer: String::new(),
                album: String::new(),
            }]
        };
        for question in [
            format!("帮我搜索{name}然后播放"),
            format!("先搜{name}，找到后播放它"),
            format!("搜索{name}后播放"),
            format!("请帮我播放一首叫{name}的歌"),
            format!("我想听{name}"),
        ] {
            let plan =
                prepare(&question, proposed()).unwrap_or_else(|e| panic!("{question} {e:?}"));
            assert!(matches!(plan.as_slice(), [Play { name: title, .. }] if title == name));
        }
        for question in [
            format!("搜索{name}，不要播放它"),
            format!("只搜{name}"),
            format!("搜索{name}，播第一首"),
            format!("请解释一下“播放{name}”"),
        ] {
            assert!(prepare(&question, proposed()).is_err(), "{question}");
        }
    }
}

#[test]
fn non_requests_never_authorize_player_writes() {
    for (verb, action) in [
        ("暂停", json!({"pause":{}})),
        ("切到下一首", json!({"next":{}})),
        ("静音", json!({"mute":{"enabled":true}})),
        ("取消静音", json!({"mute":{"enabled":false}})),
        (
            "调高音量",
            json!({"volume":{"mode":"increase","percent":10}}),
        ),
        ("收藏这首歌", json!({"collect":{"enabled":true}})),
        ("取消收藏", json!({"collect":{"enabled":false}})),
        ("跳到30秒", json!({"seek":{"seconds":30}})),
        ("播放明天你好", json!({"play":{"name":"明天你好"}})),
    ] {
        let proposed = || vec![serde_json::from_value(action.clone()).unwrap()];
        assert!(
            prepare(&format!("请帮我{verb}"), proposed()).is_ok(),
            "{verb}"
        );
        for prefix in [
            "我不想",
            "现在不要",
            "先别",
            "你刚才是不是",
            "我没要求你",
            "等我回来再",
            "明天七点",
            "30秒后",
            "教我怎么",
        ] {
            let question = format!("{prefix}{verb}");
            assert!(prepare(&question, proposed()).is_err(), "{question}");
        }
    }
    assert!(prepare("我喜欢这首歌", vec![Collect { enabled: true }]).is_err());
    assert!(prepare("把音乐取消静音", vec![Mute { enabled: true }]).is_err());
}

#[test]
fn artist_can_follow_the_search_but_must_match_the_requested_version() {
    let song = |artist: &str| {
        vec![Play {
            name: "明天你好".into(),
            singer: artist.to_owned(),
            album: String::new(),
        }]
    };
    for text in [
        "播放牛奶咖啡唱的《明天，你好》",
        "播放牛奶咖啡的明天你好",
        "帮我播放牛奶咖啡的《明天，你好》",
        "帮我搜一下明天你好然后播放牛奶咖啡唱的那一版",
        "帮我搜索牛奶咖啡的明天你好，然后播放明天你好",
        "帮我搜索明天你好，然后播放牛奶咖啡的明天你好",
    ] {
        let plan = prepare(text, song("牛奶咖啡")).unwrap();
        assert!(matches!(plan.as_slice(), [Play { singer, .. }] if singer == "牛奶咖啡"));
        for wrong in ["", "其他歌手", "咖啡"] {
            assert!(prepare(text, song(wrong)).is_err(), "{text} {wrong}");
        }
    }
    for text in [
        "明天你好这首歌，帮我播放一下吧",
        "帮我搜索明天你好，然后点击播放",
    ] {
        let plan = prepare(text, song("猜测")).unwrap();
        assert!(matches!(plan.as_slice(), [Play { singer, .. }] if singer.is_empty()));
    }
}
