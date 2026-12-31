//! DeepSeek plans the actions. Explicit spoken cues can flag conflicts, but
//! punctuation and the number of natural-language phrases are not a plan.
//! Never generate actions from a text answer or from ordinary transcription.
use super::{Error, MAX_STEPS, MusicAction, VolumeMode, invalid, validate};
use MusicAction::*;

fn clean(mut s: &str) -> &str {
    let trim = |c: char| c.is_whitespace() || "，,。！!；;、".contains(c);
    s = s.trim_matches(trim);
    while let Some(rest) = [
        "麻烦你",
        "麻烦",
        "请你",
        "请",
        "帮我",
        "给我",
        "首先",
        "先",
        "再",
    ]
    .iter()
    .find_map(|prefix| s.strip_prefix(prefix))
    {
        s = rest.trim_start_matches(trim);
    }
    s
}

fn has(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.contains(w))
}

fn strip<'a>(s: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes
        .iter()
        .find_map(|p| s.strip_prefix(p))
        .map(str::trim)
}

// More weight is given to a title explicitly marked with 《》 or 叫.
// Keep descriptive words and a possible artist separate from the song title.
fn direct_title(s: &str) -> Option<(&str, bool)> {
    let target = strip(
        s,
        &[
            "播放",
            "放一首",
            "放首",
            "我想听",
            "想听",
            "我要听",
            "来一首",
            "点一首",
            "放",
        ],
    )?;
    if let Some((_, rest)) = target.split_once('《')
        && let Some((title, _)) = rest.split_once('》')
    {
        return Some((title.trim(), true));
    }
    if let Some((prefix, rest)) = target.split_once('叫')
        && (prefix.is_empty() || has(prefix, &["那个", "那首", "一首", "名字", "歌名", "，", ","]))
    {
        let rest = rest.strip_prefix("做").unwrap_or(rest).trim();
        let rest = rest.strip_suffix('吧').unwrap_or(rest);
        let title = [
            "的那首歌",
            "的日本音乐",
            "的日语歌",
            "的音乐",
            "的歌曲",
            "这首歌",
            "的歌",
        ]
        .iter()
        .find_map(|suffix| rest.strip_suffix(suffix))
        .unwrap_or(rest);
        return Some((title.trim(), true));
    }
    let target = strip(target, &["一首", "一下"]).unwrap_or(target);
    if target.contains(['，', ','])
        || matches!(
            target,
            "" | "音乐" | "歌曲" | "歌" | "它" | "这首歌" | "下一首" | "上一首"
        )
    {
        return None;
    }
    Some((target, false))
}

fn region(s: &str) -> bool {
    matches!(
        s,
        "日本" | "日文" | "日语" | "英文" | "英语" | "韩国" | "韩语" | "中文" | "粤语" | "国语"
    )
}

fn search_artist<'a>(clause: &str, name: &str, keywords: &'a str) -> &'a str {
    // Preserve an artist from the search terms if spoken explicitly or a
    // separate Latin artist alongside a non-Latin title (e.g. YOASOBI 群青).
    if let Some(extra) = keywords
        .strip_prefix(name)
        .or_else(|| keywords.strip_suffix(name))
    {
        let extra =
            extra.trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '《' | '》'));
        if !extra.is_empty()
            && !region(extra)
            && (clause.contains(&format!("{extra}的"))
                || (!name.is_ascii()
                    && extra.chars().all(|c| c.is_ascii_alphabetic() || c == ' ')
                    && extra.chars().any(char::is_uppercase)))
        {
            return extra;
        }
    }
    ""
}

fn repair_search(
    clause: &str,
    title: &str,
    explicit: bool,
    keywords: &str,
) -> Result<MusicAction, Error> {
    let keywords = keywords.trim();
    let mut name = title;
    let mut singer = "";
    if !explicit
        && let Some((prefix, rest)) = title.split_once('的')
        && !prefix.is_empty()
        && !rest.is_empty()
        && !keywords.contains(title)
        && keywords.contains(rest)
        && (region(prefix) || keywords.contains(prefix))
    {
        name = rest.trim();
        if !region(prefix) {
            singer = prefix.trim();
        }
    }
    if singer.is_empty() {
        singer = search_artist(clause, name, keywords);
    }
    if name.is_empty() || (!explicit && !keywords.to_lowercase().contains(&name.to_lowercase())) {
        return Err(invalid("unclear_play_target"));
    }
    log::info!(
        "chat corrected=search_to_play singer_provided={}",
        !singer.is_empty()
    );
    Ok(Play {
        name: name.into(),
        singer: singer.into(),
        album: String::new(),
    })
}

fn align(clause: &str, step: &mut MusicAction) -> Result<(), Error> {
    let only_search = strip(clause, &["只搜", "仅搜", "只查", "光搜"]).is_some()
        || (clause.starts_with('搜')
            && !has(clause, &["并播放", "放出来", "播放它", "来听", "想听"]));
    if only_search && !matches!(step, Search { .. }) {
        return Err(invalid("search_only"));
    }
    if matches!(step, Play { .. } | Resume {} | Search { .. })
        && !only_search
        && has(
            clause,
            &[
                "别放",
                "别播",
                "不播",
                "不要放",
                "不要播",
                "不用播",
                "不想听",
                "别继续",
            ],
        )
    {
        return Err(invalid("negated"));
    }
    if let Some((title, explicit)) = direct_title(clause) {
        match step {
            Search { keywords } if !has(clause, &["只搜", "只查", "怎么", "为什么", "“", "”"]) =>
            {
                *step = repair_search(clause, title, explicit, keywords)?;
            }
            Play { name, singer, .. } => {
                let clean_name = name.trim().trim_matches(['《', '》']);
                if explicit
                    && !title.is_empty()
                    && clean_name != title
                    && clean_name.contains(title)
                {
                    // A provider can put the whole query into the title field.
                    if singer.is_empty() {
                        *singer = search_artist(clause, title, clean_name).into();
                    }
                    *name = title.to_owned();
                    log::info!("chat corrected=play_title");
                    return Ok(());
                }
                let lower = clean_name.to_lowercase();
                let title = title.to_lowercase();
                if lower.is_empty()
                    || (explicit
                        && title != lower
                        && title.trim_end_matches(['吧', '啊', '呀', '呢', '？', '?']) != lower)
                    || (!explicit
                        && !title.contains(&lower)
                        && !has(&title, &["那首", "那个", "那支"]))
                {
                    return Err(invalid("unclear_play_target"));
                }
                *name = clean_name.to_owned();
            }
            _ => {}
        }
    }
    Ok(())
}

// These fragments supply hints, not a second copy of the model's plan.
fn clauses(question: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_title = false;
    for (i, ch) in question.char_indices() {
        match ch {
            '《' => in_title = true,
            '》' => in_title = false,
            _ => {}
        }
        if in_title || i < start {
            continue;
        }
        let rest = &question[i..];
        let Some(sep) = [
            "然后",
            "接着",
            "最后",
            "之后",
            "并且",
            "并",
            "再",
            "顺便",
            "同时",
            "还要",
            "以及",
            "接下来",
            "和",
            "，",
            ",",
            "。",
            "；",
            ";",
            "、",
        ]
        .iter()
        .find(|s| rest.starts_with(**s)) else {
            continue;
        };
        let tail = clean(&rest[sep.len()..]);
        if !matches!(
            *sep,
            "然后" | "接着" | "并且" | "顺便" | "同时" | "还要" | "接下来"
        ) && strip(
            tail,
            &[
                "把",
                "将",
                "播放",
                "放",
                "我想听",
                "想听",
                "点一首",
                "来一首",
                "调",
                "音量",
                "切",
                "下一首",
                "上一首",
                "暂停",
                "继续",
                "收藏",
                "静音",
                "取消",
                "跳",
                "查",
                "搜",
                "找",
                "只搜",
                "仅搜",
                "告诉我",
                "快进",
                "降低",
                "提高",
                "大声",
                "小声",
                "问",
                "看",
            ],
        )
        .is_none()
        {
            continue;
        }
        let part = clean(&question[start..i]);
        if !part.is_empty() {
            parts.push(part.to_owned());
        }
        start = i + sep.len();
    }
    let tail = clean(&question[start..]);
    if !tail.is_empty() {
        parts.push(tail.to_owned())
    }
    parts
}

// Treat references back to the search as one request. A different title,
// a negation or a result number must never be swallowed as a pronoun.
fn refers_to_search(rest: &str, target: &str) -> bool {
    let rest = rest.trim_end_matches(['吧', '啊', '呀', '呢', '？', '?']);
    if direct_title(rest).is_some_and(|(name, _)| name.trim_matches(['《', '》']) == target) {
        return true;
    }
    let object = [
        "这首音乐",
        "这首歌曲",
        "这首歌",
        "这首",
        "这支歌",
        "这首曲子",
        "这首曲",
        "它",
    ];
    let mut rest = rest;
    if let Some(s) = strip(rest, &["把", "将"]) {
        let Some(s) = strip(s, &object) else {
            return false;
        };
        rest = clean(s);
    }
    let Some(s) = strip(rest, &["进行播放", "播放", "放"]) else {
        return false;
    };
    let s = strip(s, &["一下"]).unwrap_or(s);
    let s = strip(s, &object).unwrap_or(s);
    matches!(s, "" | "出来" | "一下" | "给我听" | "来听" | "一下给我听")
}

// “先搜 X 再播放它” is one searchPlay, even in a longer sequence.
// Resume would start the previous song, so never send it for this pair.
fn fold_search_play(parts: &mut Vec<String>, steps: &mut Vec<MusicAction>) -> Result<(), Error> {
    for i in (1..parts.len()).rev() {
        let Some(term) = strip(
            &parts[i - 1],
            &["搜索一下", "搜一下", "搜索", "搜", "找一下", "查找", "找"],
        ) else {
            continue;
        };
        let target = term.trim_matches(['《', '》']);
        if !refers_to_search(&parts[i], target) {
            continue;
        }
        if matches!(target, "" | "一首歌" | "它" | "这首歌" | "一首音乐")
            || has(term, &["搜索结果", "第一首", "结果里"])
        {
            return Err(invalid("unclear_play_target"));
        }
        let play = format!("播放{term}");
        if steps.len() == parts.len() && matches!(steps[i - 1], Search { .. }) {
            match steps[i] {
                Play { .. } => {
                    steps.remove(i - 1);
                }
                Resume {} => {
                    steps.remove(i);
                }
                _ => return Err(invalid("unclear_play_target")),
            }
        }
        parts[i - 1] = play;
        parts.remove(i);
        log::info!("chat combined=search_then_play");
    }
    Ok(())
}

// Only cross-check explicit amounts. Leave free-form amounts to the model.
fn volume_amount(part: &str) -> Option<usize> {
    if let Some((before, _)) = part.rsplit_once('成') {
        let digit = before.trim_end().chars().last()?;
        return "零一二三四五六七八九十"
            .chars()
            .position(|d| d == digit)
            .or_else(|| digit.to_digit(10).map(|d| d as usize))
            .map(|d| d * 10);
    }
    let mut digits = part
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty());
    let target = digits.next()?.parse().ok()?;
    digits.next().is_none().then_some(target)
}

fn matches_step(part: &str, step: &MusicAction) -> Option<bool> {
    let track = strip(part, &["切换到", "切到", "切换", "播放", "切", "放"]).unwrap_or(part);
    Some(if track.starts_with("下一首") {
        matches!(step, Next {})
    } else if track.starts_with("上一首") {
        matches!(step, Previous {})
    } else if part.starts_with("暂停") {
        matches!(step, Pause {})
    } else if part.starts_with("继续") {
        matches!(step, Resume {})
    } else if part.starts_with("收藏")
        || part.starts_with("取消收藏")
        || (part.starts_with('把') && part.contains("收藏") && !part.contains("播放"))
    {
        matches!(step, Collect { enabled } if *enabled != part.contains("取消收藏"))
    } else if part.starts_with("静音") || part.starts_with("取消静音") {
        matches!(step, Mute { enabled } if *enabled == part.starts_with("静音"))
    } else if part.starts_with("跳到") || part.starts_with("跳转") {
        matches!(step, Seek { .. })
    } else if part.starts_with("告诉我") || part.starts_with("查询") {
        matches!(step, Status {})
    } else if direct_title(part).is_some() {
        matches!(step, Play { .. } | Search { .. })
    } else if strip(part, &["搜", "找", "只搜", "仅搜"]).is_some() {
        matches!(step, Search { .. } | Play { .. })
    } else if (part.contains("音量") && has(part, &["调", "设", "提高", "降低", "到"]))
        || strip(
            part,
            &["调大", "调小", "调高", "调低", "调到", "降低", "提高"],
        )
        .is_some()
    {
        let Volume { mode, percent } = step else {
            return Some(false);
        };
        let mode_ok = if has(part, &["到", "设为"]) {
            matches!(mode, VolumeMode::Set)
        } else if has(part, &["调大", "调高", "提高", "增大"]) {
            matches!(mode, VolumeMode::Increase)
        } else if has(part, &["调小", "调低", "降低", "减小"]) {
            matches!(mode, VolumeMode::Decrease)
        } else {
            true
        };
        mode_ok && volume_amount(part).is_none_or(|v| v == usize::from(*percent))
    } else {
        return None;
    })
}

// When there are fewer boundaries than steps, check for action cues without
// trying to force another split. Repeated actions need separate evidence.
fn mentions(part: &str, step: &MusicAction) -> bool {
    match step {
        Play { name, .. } => part
            .to_lowercase()
            .contains(&name.trim_matches(['《', '》']).to_lowercase()),
        Search { .. } => has(part, &["搜", "查找", "找一下"]),
        Next {} => has(part, &["下一首", "下首", "切歌", "换首", "换一首"]),
        Previous {} => has(part, &["上一首", "上首"]),
        Pause {} => has(part, &["暂停", "停一下", "停掉", "停下"]),
        Resume {} => has(part, &["继续", "恢复播放", "接着放"]),
        Volume { .. } => has(
            part,
            &[
                "音量", "声音", "调大", "调小", "调高", "调低", "大声", "小声",
            ],
        ),
        Mute { .. } => part.contains("静音"),
        Seek { .. } => has(part, &["进度", "跳", "快进", "快退", "拖到"]),
        Collect { .. } => has(part, &["收藏", "喜欢", "红心"]),
        Status {} => has(
            part,
            &["告诉我", "什么", "多少", "谁", "查询", "状态", "哪首"],
        ),
    }
}

fn check_compact(question: &str, steps: &[MusicAction]) -> Result<(), Error> {
    if has(
        question,
        &[
            "只搜", "仅搜", "别放", "别播", "不要", "不用", "不想", "不播", "别再",
        ],
    ) {
        return Err(invalid("negated"));
    }
    for (i, step) in steps.iter().enumerate() {
        if !mentions(question, step)
            || steps[..i]
                .iter()
                .any(|prev| std::mem::discriminant(prev) == std::mem::discriminant(step))
        {
            return Err(invalid("extra_action"));
        }
    }
    log::info!("chat plan alignment=model_compact");
    Ok(())
}

// Repair a shuffled response only if each spoken step has a unique partner.
// No command is dispatched until the complete reordered plan passes validation.
fn order(parts: &[String], steps: &mut [MusicAction]) -> Result<(), Error> {
    debug_assert_eq!(parts.len(), steps.len());
    if parts
        .iter()
        .zip(steps.iter())
        .all(|(part, step)| matches_step(part, step) != Some(false))
    {
        return Ok(());
    }
    if steps.len() == 1 {
        return Err(invalid("action_conflict"));
    }
    for (i, part) in parts.iter().enumerate() {
        let mut candidates = steps
            .iter()
            .enumerate()
            .filter(|(_, step)| matches_step(part, step) == Some(true));
        let Some((j, _)) = candidates.next() else {
            return Err(invalid("step_order"));
        };
        if j < i || candidates.next().is_some() {
            return Err(invalid("step_order"));
        }
        steps.swap(i, j);
    }
    log::info!("chat corrected=step_order");
    Ok(())
}

pub fn prepare(question: &str, mut steps: Vec<MusicAction>) -> Result<Vec<MusicAction>, Error> {
    if !(1..=MAX_STEPS).contains(&steps.len()) {
        return Err(invalid("call_count"));
    }
    let mut parts = clauses(question);
    if parts.is_empty()
        || parts.iter().any(|p| {
            strip(
                p,
                &[
                    "如果",
                    "假如",
                    "假设",
                    "不要",
                    "不用",
                    "别",
                    "不想",
                    "不需要",
                    "怎么",
                    "为什么",
                    "“",
                ],
            )
            .is_some()
                || has(p, &["分钟后", "秒后", "小时后", "定时", "过一会", "等一会"])
        })
    {
        return Err(invalid("negated"));
    }
    let fragments = parts.len();
    // Don't give an introductory greeting or player name an action slot.
    // Keep explicit actions even when the model has omitted them.
    if parts.len() > 1 {
        parts.retain(|p| {
            matches_step(p, &steps[0]).is_some()
                || steps.iter().any(|step| mentions(p, step))
                || (p.contains("播放") && !p.ends_with("播放器"))
                || has(
                    p,
                    &[
                        "声音", "音量", "收藏", "静音", "暂停", "切歌", "跳到", "继续", "别",
                        "不要", "不用", "只搜",
                    ],
                )
        });
    }
    fold_search_play(&mut parts, &mut steps)?;
    // A single request may be restated, e.g. “我想听一首日本歌，播放群青”.
    if let [Play { .. }] = steps.as_slice()
        && let [intro, song] = parts.as_slice()
        && let Some(kind) = strip(intro, &["我想听", "想听", "我要听", "播放", "放"])
        && matches!(
            kind.strip_prefix("一首").unwrap_or(kind),
            "歌" | "音乐" | "歌曲" | "日本歌" | "日语歌" | "英文歌" | "中文歌"
        )
        && mentions(song, &steps[0])
    {
        parts.remove(0);
    }
    log::info!(
        "chat plan fragments={fragments} hints={} steps={}",
        parts.len(),
        steps.len()
    );
    if parts.len() == steps.len() {
        order(&parts, &mut steps)?;
        for (part, step) in parts.iter().zip(&mut steps) {
            align(part, step)?;
        }
    } else if parts.len() > steps.len() {
        return Err(invalid("missing_action"));
    } else if steps.len() == 1 {
        align(clean(question), &mut steps[0])?;
    } else {
        check_compact(question, &steps)?;
    }
    let mut played = false;
    let total = steps.len();
    for (i, step) in steps.iter_mut().enumerate() {
        if let Play {
            name,
            singer,
            album,
        } = step
        {
            let spoken = if parts.len() == total && total > 1 {
                parts[i].as_str()
            } else {
                question
            };
            // LX adds singer to the actual search query. Don't turn a guessed
            // artist into a filter when only the song name was requested.
            let normalized = |s: &str| s.split_whitespace().collect::<String>().to_lowercase();
            let text = normalized(spoken);
            if !singer.is_empty()
                && !text.contains(&normalized(singer))
                && text.contains(&normalized(name))
                && !has(
                    spoken,
                    &[
                        "日本", "日语", "日文", "韩国", "韩语", "英文", "英语", "粤语", "国语",
                        "唱的", "版本", "原唱", "翻唱",
                    ],
                )
            {
                singer.clear();
                log::info!("chat corrected=omit_inferred_singer step={}", i + 1);
            }
            if !album.is_empty() && !text.contains(&normalized(album)) && !spoken.contains("专辑")
            {
                album.clear();
                log::info!("chat corrected=omit_inferred_album step={}", i + 1);
            }
        }
        validate(step)?;
        // The scheme cannot confirm a search page or a queue insertion.
        // Never run a dependent command against an unrelated current track.
        if i + 1 < total
            && (matches!(step, Search { .. }) || (played && matches!(step, Play { .. })))
        {
            return Err(invalid("unverifiable_intermediate_step"));
        }
        played |= matches!(step, Play { .. });
    }
    Ok(steps)
}
