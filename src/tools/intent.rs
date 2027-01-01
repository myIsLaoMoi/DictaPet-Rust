//! DeepSeek plans the actions. Explicit spoken cues can flag conflicts, but
//! punctuation and the number of natural-language phrases are not a plan.
//! Never generate actions from a text answer or from ordinary transcription.
use super::{Error, MAX_STEPS, MusicAction, VolumeMode, invalid, same_title, title_key, validate};
use MusicAction::*;

mod song;
use song::{direct_title, fold_search_play, refers_to_search, search_term};

fn clean(mut s: &str) -> &str {
    let trim = |c: char| c.is_whitespace() || "，,。！!；;、".contains(c);
    s = s.trim_matches(trim);
    loop {
        // The app name and politeness markers can come in either order.
        let polite = strip(
            s,
            &[
                "麻烦你",
                "麻烦",
                "请你",
                "请",
                "帮我",
                "帮忙",
                "给我",
                "首先",
                "现在就",
                "现在",
                "直接",
                "立刻",
                "先",
                "再",
                "你能不能",
                "能不能",
                "你能",
                "你可以",
                "可不可以",
                "可以帮我",
                "能帮我",
                "能否",
                "我想让你",
            ],
        );
        let player = || {
            let rest = strip(s, &["打开", "在", "去", "用"])?;
            let rest = rest
                .strip_prefix("洛雪")
                .and_then(|name| strip(name, &["音乐播放器", "音乐软件", "音乐", "播放器"]))
                .or_else(|| strip(rest, &["洛雪", "音乐播放器", "音乐软件"]))?;
            Some(strip(rest, &["里面", "里", "中"]).unwrap_or(rest))
        };
        let Some(rest) = polite.or_else(player) else {
            return s;
        };
        s = rest.trim_start_matches(trim);
    }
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

fn without_tone(s: &str) -> &str {
    s.trim_end_matches(['吧', '啊', '呀', '呢', '吗', '？', '?'])
}

// These fragments supply hints, not a second copy of the model's plan.
fn clauses(question: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_title = false;
    for (i, ch) in question.char_indices() {
        match ch {
            '《' | '“' => in_title = true,
            '》' | '”' => in_title = false,
            _ => {}
        }
        if in_title || i < start {
            continue;
        }
        let rest = &question[i..];
        let Some(sep) = [
            "搜索完了",
            "搜索完",
            "搜到之后",
            "搜到以后",
            "搜到后",
            "搜出来以后",
            "搜到了就",
            "找到了就",
            "找到之后",
            "找到以后",
            "找到后",
            "搜到就",
            "找到就",
            "然后",
            "接着",
            "最后",
            "之后",
            "后",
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
            "成",
            "%",
            "％",
        ]
        .iter()
        .find(|s| rest.starts_with(**s)) else {
            continue;
        };
        if *sep == "后" {
            // Bare 后 only links a search to a following playback request.
            // It can also end a title (下一站天后) or a time qualifier.
            let lead = clean(&question[start..i]);
            if strip(
                rest[sep.len()..].trim_start(),
                &["播放", "放", "播", "再播", "再放"],
            )
            .is_none()
                || search_term(lead).is_none()
                || lead.ends_with(['秒', '分', '钟', '时'])
                || lead.strip_suffix('天').and_then(trailing_number).is_some()
            {
                continue;
            }
        }
        let tail = clean(&rest[sep.len()..]);
        // "然后" can be part of a title too. A connector on its own is
        // insufficient evidence for another command.
        if strip(
            tail,
            &[
                "把",
                "将",
                "播放",
                "放",
                "播",
                "开始播放",
                "进行播放",
                "点",
                "我想听",
                "想听",
                "点一首",
                "来一首",
                "调",
                "音量",
                "声音",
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
                "只找",
                "仅找",
                "告诉我",
                "快进",
                "快退",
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
        // A percentage can run directly into the next command. Keep the
        // unit in the preceding fragment for numeric validation.
        let end = if matches!(*sep, "成" | "%" | "％") {
            i + sep.len()
        } else {
            i
        };
        let part = clean(&question[start..end]);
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

// Only compare unambiguous spoken amounts. Leave "a bit louder" to the model.
fn trailing_number(text: &str) -> Option<u32> {
    let text = text.trim_end();
    let number = text
        .rsplit(|c: char| !c.is_ascii_digit() && !"零一二两三四五六七八九十百".contains(c))
        .next()?;
    if let Ok(value) = number.parse() {
        return Some(value);
    }
    let digit = |s: &str| match s {
        "两" => Some(2),
        _ if s.chars().count() == 1 => "零一二三四五六七八九"
            .chars()
            .position(|c| s.starts_with(c))
            .map(|i| i as u32),
        _ => None,
    };
    match number {
        "一百" => Some(100),
        _ => {
            if let Some((tens, units)) = number.split_once('十') {
                let high = if tens.is_empty() { 1 } else { digit(tens)? };
                let low = if units.is_empty() { 0 } else { digit(units)? };
                Some(high * 10 + low)
            } else {
                digit(number)
            }
        }
    }
}

fn volume_amount(part: &str) -> Option<u32> {
    let part = without_tone(part);
    if let Some(before) = part.strip_suffix('成') {
        return trailing_number(before)?.checked_mul(10);
    }
    trailing_number(part.trim_end_matches(['%', '％']))
}

fn seek_seconds(part: &str) -> Option<u32> {
    let part = without_tone(part).trim_end_matches(['秒', '钟']);
    if let Some((before, after)) = part.split_once(['分', ':', '：']) {
        let minutes = trailing_number(before)?;
        let seconds = match after.trim().trim_start_matches('钟') {
            "" => 0,
            "半" => 30,
            text => trailing_number(text)?,
        };
        minutes.checked_mul(60)?.checked_add(seconds)
    } else {
        trailing_number(part)
    }
}

fn status_question(part: &str) -> bool {
    has(
        part,
        &[
            "播放", "歌", "唱", "进度", "音量", "声音", "静音", "收藏", "暂停",
        ],
    ) && (has(
        part,
        &["什么", "哪首", "谁在唱", "谁唱", "多少", "是不是", "还是"],
    ) || has(part, &["了吗", "了嘛", "状态吗"])
        || part.ends_with("了没有"))
}

fn matches_step(part: &str, step: &MusicAction) -> Option<bool> {
    // Even a single proposed action must be grounded outside a quoted name.
    // Keep the brackets so a playback request still has a visible object.
    let masked;
    let part = if part.contains(['《', '“']) {
        masked = command_context(part, &[]);
        masked.as_str()
    } else {
        part
    };
    let track = strip(part, &["切换到", "切到", "切换", "播放", "切", "放"]).unwrap_or(part);
    Some(if matches!(step, Status {}) && status_question(part) {
        true
    } else if track.starts_with("下一首") {
        matches!(step, Next {})
    } else if track.starts_with("上一首") {
        matches!(step, Previous {})
    } else if part.starts_with("暂停") {
        matches!(step, Pause {})
    } else if part.starts_with("继续")
        || matches!(
            without_tone(part),
            "播放" | "播放一下" | "开始播放" | "播放音乐" | "播放当前歌曲" | "放歌" | "放音乐"
        )
    {
        matches!(step, Resume {})
    } else if part.starts_with("收藏")
        || part.starts_with("取消收藏")
        || (part.starts_with('把') && part.contains("收藏") && !part.contains("播放"))
    {
        matches!(step, Collect { enabled } if *enabled != part.contains("取消"))
    } else if part.starts_with("静音") || part.starts_with("取消静音") {
        matches!(step, Mute { enabled } if *enabled == part.starts_with("静音"))
    } else if strip(part, &["跳到", "跳转", "拖到", "快进", "快退", "把进度"]).is_some()
    {
        (!has(part, &["快进", "快退"]) || part.contains('到'))
            && matches!(step, Seek { seconds } if seek_seconds(part).is_none_or(|v| v == *seconds))
    } else if part.starts_with("告诉我") || part.starts_with("查询") {
        matches!(step, Status {})
    } else if direct_title(part).is_some() {
        matches!(step, Play { .. } | Search { .. })
    } else if search_term(part).is_some() {
        matches!(step, Search { .. } | Play { .. })
    } else if (has(part, &["音量", "声音"])
        && has(
            part,
            &[
                "调", "设", "提高", "降低", "到", "大点", "小点", "大一", "小一",
            ],
        ))
        || strip(
            part,
            &["调大", "调小", "调高", "调低", "调到", "降低", "提高"],
        )
        .is_some()
    {
        let Volume { mode, percent } = step else {
            return Some(false);
        };
        let mode_ok = if has(part, &["到", "设为", "调至", "调成"]) {
            matches!(mode, VolumeMode::Set)
        } else if has(part, &["调大", "调高", "提高", "增大", "大点", "大一"]) {
            matches!(mode, VolumeMode::Increase)
        } else if has(part, &["调小", "调低", "降低", "减小", "小点", "小一"]) {
            matches!(mode, VolumeMode::Decrease)
        } else {
            true
        };
        mode_ok && volume_amount(part).is_none_or(|v| v == u32::from(*percent))
    } else {
        return None;
    })
}

fn cue(part: &str, step: &MusicAction) -> Option<usize> {
    let words: &[&str] = match step {
        Play { .. } => &["放", "播", "想听", "要听", "来一首", "点一首", "来听"],
        Search { .. } => &["搜", "查找", "找一下"],
        Next {} => &["下一首", "下首", "切歌", "换首", "换一首"],
        Previous {} => &["上一首", "上首"],
        Pause {} => &["暂停", "停一下", "停掉", "停下"],
        Resume {} => &["继续", "恢复播放", "接着放"],
        Volume { .. } => &[
            "音量", "声音", "调大", "调小", "调高", "调低", "调到", "降低", "提高", "大声", "小声",
        ],
        Mute { .. } => &["取消静音", "静音"],
        Seek { .. } => &["进度", "跳", "快进", "快退", "拖到"],
        Collect { .. } => &["取消收藏", "收藏", "加入喜欢", "点喜欢", "红心"],
        Status {} => &["告诉我", "什么", "多少", "谁", "查询", "状态", "哪首"],
    };
    words.iter().filter_map(|w| part.find(w)).min()
}

fn mentions(part: &str, step: &MusicAction) -> bool {
    let context = command_context(part, std::slice::from_ref(step));
    cue(&context, step).is_some()
        && match step {
            Play { name, .. } => title_key(part).contains(&title_key(name)),
            Mute { enabled } | Collect { enabled } => *enabled != context.contains("取消"),
            _ => true,
        }
}

// When ASR omitted separators, locate the model's actions in the utterance
// and validate each span just like a punctuated command. Never let missing
// punctuation bypass direction, amount, title or order checks.
fn compact_parts(parts: &[String], steps: &[MusicAction]) -> Result<Vec<String>, Error> {
    let text = parts.join("，");
    let commands = command_context(&text, steps);
    let mut positions = steps
        .iter()
        .map(|step| cue(&commands, step).ok_or_else(|| invalid("extra_action")))
        .collect::<Result<Vec<_>, _>>()?;
    if positions.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(invalid("step_order"));
    }
    positions[0] = 0;
    positions.push(text.len());
    log::info!("chat plan alignment=model_compact");
    Ok(positions
        .windows(2)
        .map(|pair| clean(&text[pair[0]..pair[1]]).to_owned())
        .collect())
}

// Repair a shuffled response only if each spoken step has a unique partner.
// No command is dispatched until the complete reordered plan passes validation.
fn order(parts: &[String], steps: &mut [MusicAction]) -> Result<(), Error> {
    debug_assert_eq!(parts.len(), steps.len());
    if parts
        .iter()
        .zip(steps.iter())
        .all(|(part, step)| matches_step(part, step).unwrap_or_else(|| mentions(part, step)))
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

// Keep byte offsets intact so compact_parts can split the original text
// without treating “暂停” in a title as a separate pause command.
fn command_context(clause: &str, steps: &[MusicAction]) -> String {
    let mut context = String::with_capacity(clause.len());
    let mut rest = clause;
    while let Some((prefix, tail)) = rest.split_once(['《', '“']) {
        let Some((title, suffix)) = tail.split_once(['》', '”']) else {
            break;
        };
        context.push_str(prefix);
        context.push('《');
        context.extend(std::iter::repeat_n(' ', title.len()));
        context.push('》');
        rest = suffix;
    }
    context.push_str(rest);
    if context.contains('《') {
        return context;
    }
    let target = direct_title(clause)
        .map(|(title, _)| title)
        .or_else(|| search_term(clause));
    if let Some(target) = target {
        for step in steps {
            let name = match step {
                Play { name, .. } => name,
                Search { keywords } => keywords,
                _ => continue,
            }
            .trim();
            if !name.is_empty()
                && target.contains(name)
                && let Some(i) = context.find(name)
                && i > 0
            {
                context.replace_range(i..i + name.len(), &" ".repeat(name.len()));
            }
        }
    }
    context
}

fn blocked(clause: &str, steps: &[MusicAction]) -> bool {
    let context = command_context(clause, steps);
    let p = context.as_str();
    let conditional = strip(
        p,
        &[
            "如果", "假如", "假设", "要是", "等我", "等到", "等会", "等下",
        ],
    )
    .is_some();
    let question = status_question(p);
    // A final per-step check below binds a question to Status even when a
    // longer plan also contains explicit player changes in other clauses.
    let read_only = question && steps.iter().any(|s| matches!(s, Status {}));
    let discussion = (!read_only
        && (question
            || clause.starts_with('“')
            || strip(p, &["正在播放", "谁在", "我说", "我刚", "你以前"]).is_some()
            || has(
                p,
                &[
                    "怎么",
                    "为什么",
                    "如何",
                    "教我",
                    "解释",
                    "什么意思",
                    "我想知道",
                    "收费吗",
                    "是不是",
                ],
            )))
        || p.contains("刚才");
    let scheduled = has(p, &["分钟后", "秒后", "小时后", "定时", "过一会", "等一会"])
        || p.split_once('点').is_some_and(|(before, after)| {
            // "调低一点音量" is a relative adjustment, not one o'clock.
            !after.is_empty()
                && trailing_number(before).is_some_and(|hour| {
                    hour <= 24
                        && (hour != 1
                            || before == "一"
                            || before.ends_with('1')
                            || has(
                                before,
                                &["今天", "明天", "早上", "下午", "晚上", "中午", "凌晨"],
                            ))
                })
        });
    // A positive search may end with "不要播放". align() still requires a
    // search tool for that clause. Never use this exception to permit a play.
    let search = search_term(p).is_some() && matches!(steps.last(), Some(Search { .. }));
    let negated = !search
        && !read_only
        && (p.starts_with(['不', '别', '没'])
            || has(p, &["不要", "不想", "不用", "不需要", "不是", "没", "别"])
            || has(p, &["不播", "不放", "不收藏", "不静音", "不暂停", "不继续"]));
    conditional || discussion || scheduled || negated
}

pub fn prepare(question: &str, mut steps: Vec<MusicAction>) -> Result<Vec<MusicAction>, Error> {
    if !(1..=MAX_STEPS).contains(&steps.len()) {
        return Err(invalid("call_count"));
    }
    let mut parts = clauses(question);
    if matches!(steps.as_slice(), [Status {}]) && question.contains("刚才") {
        return Err(invalid("history_unavailable"));
    }
    if parts.is_empty() || parts.iter().any(|p| blocked(p, &steps)) {
        return Err(invalid("negated"));
    }
    let fragments = parts.len();
    // The object can precede the verb: "明天你好这首歌，帮我播放一下".
    // Only join a literal title from a model play call, not a second action.
    if let [Play { name, .. }] = steps.as_slice()
        && let [object, command] = parts.as_slice()
        && same_title(object.strip_suffix("这首歌").unwrap_or(object), name)
        && refers_to_search(command, name)
    {
        parts = vec![format!("播放{object}")];
    }
    // Don't give an introductory greeting or player name an action slot.
    // Keep explicit actions even when the model has omitted them.
    if parts.len() > 1 {
        parts.retain(|p| {
            matches_step(p, &steps[0]).is_some()
                || steps.iter().any(|step| mentions(p, step))
                || search_term(p).is_some()
                || refers_to_search(p, "")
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
    if parts.len() > steps.len() {
        return Err(invalid("missing_action"));
    }
    if parts.len() < steps.len() {
        parts = compact_parts(&parts, &steps)?;
    }
    order(&parts, &mut steps)?;
    for (part, step) in parts.iter().zip(&mut steps) {
        song::align(part, step)?;
        // Search-only permission must not survive a conversion to playback.
        if blocked(part, std::slice::from_ref(step)) {
            return Err(invalid("negated"));
        }
    }
    let mut played = false;
    let total = steps.len();
    for (i, step) in steps.iter_mut().enumerate() {
        let spoken = if total > 1 { &parts[i] } else { question };
        song::remove_unspoken_filters(step, spoken, i + 1);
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
