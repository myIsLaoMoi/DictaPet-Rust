//! Associate search and playback with the same song only when the spoken
//! title and any explicit version agree with the proposed action.
use super::{
    Error, MusicAction, clean, has, invalid, matches_step, same_title, strip, title_key,
    without_tone,
};
use MusicAction::*;

pub(super) fn search_term(s: &str) -> Option<&str> {
    if let Some(object) = strip(s, &["把", "将"]) {
        return object
            .strip_suffix("搜出来")
            .or_else(|| object.strip_suffix("找出来"));
    }
    let verb = strip(s, &["只", "仅", "光"]).unwrap_or(s);
    let term =
        strip(verb, &["搜索", "搜", "查找", "找"]).or_else(|| strip(s, &["只查", "仅查"]))?;
    Some(strip(term, &["一下"]).unwrap_or(term))
}

fn play_target(s: &str) -> Option<&str> {
    // The object can also precede the verb without any ASR punctuation.
    if let Some(object) = strip(s, &["把", "将"]) {
        let object = without_tone(object);
        let title = [
            "找出来给我播放",
            "搜出来给我播放",
            "播放出来",
            "播放一下",
            "放出来",
            "播放",
            "放一下",
        ]
        .iter()
        .find_map(|suffix| object.strip_suffix(suffix))?;
        return Some(title.strip_suffix("这首歌").unwrap_or(title));
    }
    strip(
        s,
        &[
            "播放",
            "放一首",
            "放首",
            "我想听",
            "想听",
            "我要听",
            "来一首",
            "来首",
            "点播",
            "点一首",
            "放",
            "播",
        ],
    )
}

// More weight is given to a title explicitly marked with 《》 or 叫.
// Keep descriptive words and a possible artist separate from the song title.
pub(super) fn direct_title(s: &str) -> Option<(&str, bool)> {
    let target = play_target(s)?;
    if let Some((_, rest)) = target.split_once(['《', '“'])
        && let Some((title, _)) = rest.split_once(['》', '”'])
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
    if matches!(
        target,
        "" | "音乐" | "歌曲" | "歌" | "它" | "这首歌" | "下一首" | "上一首"
    ) {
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
        && !title_key(keywords).contains(&title_key(title))
        && title_key(keywords).contains(&title_key(rest))
        && (region(prefix) || title_key(keywords).contains(&title_key(prefix)))
    {
        name = rest.trim();
        if !region(prefix) {
            singer = prefix.trim();
        }
    }
    if singer.is_empty() {
        singer = search_artist(clause, name, keywords);
    }
    if name.is_empty() || (!explicit && !title_key(keywords).contains(&title_key(name))) {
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

// A substring alone is not evidence for a title. "明天" and "明天你好"
// are different songs. Allow a spoken artist and common request suffixes.
fn matches_title(title: &str, name: &str, singer: &str, explicit: bool) -> bool {
    if same_title(title, name) {
        return true;
    }
    if explicit {
        return false;
    }
    let target = title_key(title);
    let name = title_key(name);
    let Some((before, after)) = target.rsplit_once(&name) else {
        return false;
    };
    let suffix = without_tone(after);
    let artist_after = !singer.is_empty()
        && strip(suffix, &["歌手是", "歌手"])
            .unwrap_or(suffix)
            .trim_end_matches("演唱的")
            .trim_end_matches("唱的")
            == title_key(singer);
    let artist = before
        .strip_suffix("演唱的")
        .or_else(|| before.strip_suffix("唱的"))
        .or_else(|| before.strip_suffix('的'))
        .unwrap_or(before);
    (matches!(
        before,
        "" | "歌曲" | "歌" | "首" | "个" | "下" | "那首" | "首歌" | "这首歌" | "一首歌"
    ) || before.ends_with('叫')
        || region(artist)
        || same_title(artist, singer))
        && (artist_after
            || matches!(
                suffix,
                "" | "这首歌"
                    | "这首音乐"
                    | "这首歌曲"
                    | "给我听"
                    | "给我听听"
                    | "来听"
                    | "的歌"
                    | "的音乐"
                    | "的歌曲"
            ))
}

pub(super) fn align(clause: &str, step: &mut MusicAction) -> Result<(), Error> {
    if let Some(term) = search_term(clause) {
        // A separate playback request was already folded into "播放…".
        // Here even "不要播放它" contains "播放它", so require a positive
        // listening request with a grounded title, never just that substring.
        if let Play { name, singer, .. } = step
            && !clause.starts_with(['只', '仅', '光'])
            && ((without_tone(term).ends_with("来听") && matches_title(term, name, singer, false))
                || (term.starts_with("播放")
                    && direct_title(term)
                        .is_some_and(|(title, exact)| matches_title(title, name, singer, exact)))
                || term.match_indices(['播', '放']).any(|(i, _)| {
                    same_title(&term[..i], name) && refers_to_search(&term[i..], name)
                }))
        {
            return Ok(());
        }
        let Search { keywords } = step else {
            return Err(invalid("search_only"));
        };
        let source = title_key(term);
        if !keywords.split_whitespace().any(|word| {
            let key = title_key(word);
            !key.is_empty() && source.contains(&key)
        }) {
            return Err(invalid("unclear_search_target"));
        }
        return Ok(());
    }
    if let Some((title, explicit)) = direct_title(clause) {
        // A trailing verb in “把《X》放出来” belongs to this request. Only
        // inspect text that remains inside the extracted playback target.
        if let Some((_, tail)) = play_target(clause).and_then(|s| s.split_once(['》', '”']))
            && matches_step(
                clean(strip(tail, &["后", "以后", "前", "之前"]).unwrap_or(tail)),
                step,
            )
            .is_some()
        {
            return Err(invalid("missing_action"));
        }
        match step {
            Search { keywords } if !has(clause, &["只搜", "只查", "怎么", "为什么"]) => {
                *step = repair_search(clause, title, explicit, keywords)?;
            }
            Play { name, singer, .. } => {
                let clean_name = name.trim().trim_matches(['《', '》', '“', '”']);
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
                } else if !matches_title(title, clean_name, singer, explicit) {
                    return Err(invalid("unclear_play_target"));
                } else {
                    *name = clean_name.to_owned();
                }
            }
            _ => {}
        }
    } else if matches!(step, Play { .. }) {
        return Err(invalid("unclear_play_target"));
    }
    // Never silently turn an explicit "X 唱的" into an unfiltered request
    // or a search for a different artist. The player could start a cover.
    if let Play { name, singer, .. } = step
        && let Some(target) = play_target(clause)
        && let Some((prefix, _)) = title_key(target).rsplit_once(&title_key(name))
        && let Some(artist) = prefix
            .strip_suffix("演唱的")
            .or_else(|| prefix.strip_suffix("唱的"))
            .or_else(|| prefix.strip_suffix('的'))
        && !matches!(artist, "" | "原" | "翻" | "他" | "她" | "他们")
        && !region(artist)
        && !same_title(
            strip(artist, &["一首", "一下", "那首", "歌手"]).unwrap_or(artist),
            singer,
        )
    {
        return Err(invalid("artist_conflict"));
    }
    Ok(())
}

// Treat references back to the search as one request. A different title,
// a negation or a result number must never be swallowed as a pronoun.
pub(super) fn refers_to_search(rest: &str, target: &str) -> bool {
    if direct_title(rest)
        .is_some_and(|(name, _)| same_title(name, target) || same_title(without_tone(name), target))
    {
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
    let mut rest = without_tone(rest);
    if let Some(s) = strip(rest, &["把", "将"]) {
        let Some(s) = strip(s, &object) else {
            return false;
        };
        rest = clean(s);
    }
    let rest = strip(rest, &["给", "点击", "点", "开始", "进行"]).unwrap_or(rest);
    let Some(s) = strip(rest, &["播放", "放", "播"]) else {
        return false;
    };
    let s = strip(s, &["一下", "一遍"]).unwrap_or(s);
    let s = strip(s, &object).unwrap_or(s);
    matches!(
        s,
        "" | "出来" | "一下" | "一遍" | "给我听" | "给我听听" | "来听" | "来听一下" | "一下给我听"
    )
}

// A speaker may give the version after the title. Keep it only when the
// model actually bound that artist to this song.
fn referenced_version(phrase: &str, target: &str, steps: &[MusicAction]) -> Option<String> {
    let version = strip(phrase, &["播放", "放", "播"])?;
    steps.iter().find_map(|step| {
        let Play { name, singer, .. } = step else {
            return None;
        };
        if singer.is_empty() {
            return None;
        }
        // The artist may be repeated on just one side of the conjunction.
        if matches_title(target, name, singer, false)
            && matches_title(version, name, singer, false)
            && (same_title(target, name) || same_title(version, name))
            && [target, version]
                .iter()
                .any(|text| title_key(text).starts_with(&title_key(singer)))
        {
            return Some(format!("播放{singer}的{name}"));
        }
        if !same_title(target, name) {
            return None;
        }
        let which = version.strip_prefix(singer.trim())?.trim();
        let which = strip(which, &["演唱的", "唱的", "的"]).unwrap_or(which);
        matches!(
            without_tone(which),
            "那一版" | "那版" | "版本" | "那个版本" | "版"
        )
        .then(|| format!("播放{singer}的{name}"))
    })
}

// “先搜 X 再播放它” is one searchPlay, even in a longer sequence.
// Resume would start the previous song, so never send it for this pair.
pub(super) fn fold_search_play(
    parts: &mut Vec<String>,
    steps: &mut Vec<MusicAction>,
) -> Result<(), Error> {
    for i in (1..parts.len()).rev() {
        if parts[i - 1].starts_with(['只', '仅', '光']) {
            continue;
        }
        let Some(term) = search_term(&parts[i - 1]) else {
            continue;
        };
        let target = term.trim_matches(['《', '》', '“', '”']);
        let shared_object = term.is_empty() && direct_title(&parts[i]).is_some();
        let play = if shared_object {
            // “搜索并播放 X” names the shared object only once.
            parts[i].clone()
        } else if refers_to_search(&parts[i], target) {
            format!("播放{term}")
        } else if let Some(version) = referenced_version(&parts[i], target, steps) {
            version
        } else {
            continue;
        };
        if (!shared_object && target.is_empty())
            || matches!(target, "一首歌" | "它" | "这首歌" | "一首音乐")
            || has(term, &["搜索结果", "第一首", "结果里"])
        {
            return Err(invalid("unclear_play_target"));
        }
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

pub(super) fn remove_unspoken_filters(step: &mut MusicAction, spoken: &str, number: usize) {
    if let Play {
        name,
        singer,
        album,
    } = step
    {
        // LX adds singer to the actual search query. Don't turn a guessed
        // artist into a filter when only the song name was requested.
        // A word inside the requested title is not a second mention of an
        // artist or album (e.g. the title track of an album of the same name).
        let text = title_key(spoken);
        let title = title_key(name);
        let outside_title = |value: &str| {
            let key = title_key(value);
            text.match_indices(&title)
                .any(|(i, _)| text[..i].contains(&key) || text[i + title.len()..].contains(&key))
        };
        if !singer.is_empty()
            && !outside_title(singer)
            && text.contains(&title)
            && !has(
                &text.replacen(&title, "", 1),
                &[
                    "日本", "日语", "日文", "韩国", "韩语", "英文", "英语", "粤语", "国语", "唱的",
                    "版本", "原唱", "翻唱",
                ],
            )
        {
            singer.clear();
            log::info!("chat corrected=omit_inferred_singer step={number}");
        }
        if !album.is_empty() && !outside_title(album) && !spoken.contains("专辑") {
            album.clear();
            log::info!("chat corrected=omit_inferred_album step={number}");
        }
    }
}
