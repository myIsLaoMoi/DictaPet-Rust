//! Local LX Music adapter. No account, API key, model output URL or system volume.
use dictapet_rust::{
    Error,
    tools::{MusicAction, Preferences, Recording, VolumeMode, same_title},
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::json;
use std::{num::NonZeroU16, time::Duration};
use tokio::{
    sync::watch,
    time::{Instant, sleep, sleep_until},
};
use windows::{
    Foundation::Uri,
    System::Launcher,
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};
use winreg::{RegKey, enums::HKEY_CLASSES_ROOT};

const STATUS: &str =
    "status?filter=status,name,singer,albumName,duration,progress,volume,mute,collect";
const UNAVAILABLE: &str = "无法连接洛雪，请检查开放 API 和端口。";
const INVALID: &str = "未收到完整的洛雪状态，请检查端口和播放器版本。";
const UNCONFIRMED: &str = "已发出音乐指令，暂时无法确认结果。";
const REJECTED: &str = "洛雪未接受该指令，请检查播放器状态。";
const CANCELLED: &str = "操作已取消。";
const TEMP_VOLUME: u8 = 15;
// LX debounces persisted volume (and its API status) by 300 ms.
const VOLUME_DELAY: Duration = Duration::from_millis(400);
const PLAYER_DELAY: Duration = Duration::from_millis(160);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Playing,
    Paused,
    #[serde(alias = "stoped")]
    Stopped,
    Error,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    status: State,
    name: String,
    singer: String,
    album_name: String,
    duration: f64,
    progress: f64,
    volume: u8,
    mute: bool,
    collect: bool,
}

impl Status {
    fn check_play(&self, name: &str, singer: &str, album: &str) -> PlayCheck {
        let same = |a: &str, b: &str| {
            let normalized = |s: &str| {
                s.chars()
                    .filter(|c| !c.is_whitespace() && !matches!(c, '《' | '》'))
                    .flat_map(char::to_lowercase)
                    .collect::<String>()
            };
            let a = normalized(a);
            !a.is_empty() && a == normalized(b)
        };
        let name_ok = same_title(name, &self.name);
        let singer_ok = singer.is_empty() || same(singer, &self.singer);
        let album_ok = album.is_empty() || same(album, &self.album_name);
        let target = name_ok && singer_ok && album_ok;
        log::info!(
            "lx check_play name_match={name_ok} singer_match={singer_ok} album_match={album_ok}"
        );
        match self.status {
            State::Error if target => PlayCheck::PlayerError,
            // The previous song can still be reporting an error while LX
            // searches. Do not abort a new request on that stale error.
            State::Error => PlayCheck::OtherError,
            State::Playing if target && self.duration > 0.0 => PlayCheck::Confirmed,
            State::Playing if target => PlayCheck::Idle,
            State::Playing | State::Paused if name_ok && !target => PlayCheck::DifferentVersion,
            State::Playing => PlayCheck::OtherPlaying,
            State::Paused if !name_ok && !self.name.trim().is_empty() => PlayCheck::OtherPaused,
            State::Paused if target => PlayCheck::TargetPaused,
            _ => PlayCheck::Idle,
        }
    }

    fn same_track(&self, other: &Self) -> bool {
        !self.name.trim().is_empty()
            && self.name == other.name
            && self.singer == other.singer
            && self.album_name == other.album_name
            && self.duration == other.duration
    }

    fn description(&self) -> String {
        let state = match self.status {
            State::Playing => "正在播放",
            State::Paused => "已暂停",
            State::Stopped => "已停止",
            State::Error => "播放出错",
        };
        let time = |s: f64| format!("{}:{:02}", s as u32 / 60, s as u32 % 60);
        let mut text = format!("{state}{}", self.name.chars().take(9).collect::<String>());
        if !self.singer.is_empty() {
            text.push_str(&format!(
                " · {}",
                self.singer.chars().take(10).collect::<String>()
            ));
        }
        if self.duration > 0.0 {
            text.push_str(&format!(
                "，{}/{}",
                time(self.progress),
                time(self.duration)
            ));
        }
        let volume = self.volume;
        text.push_str(&format!("，音量{volume}%"));
        text.push_str(if self.mute {
            "，静音"
        } else {
            "，未静音"
        });
        text.push_str(if self.collect {
            "，已收藏"
        } else {
            "，未收藏"
        });
        text
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlayCheck {
    Confirmed,
    OtherPlaying,
    DifferentVersion,
    OtherPaused,
    TargetPaused,
    Idle,
    PlayerError,
    OtherError,
    NoResponse,
}

impl PlayCheck {
    fn failure(self, has_filter: bool) -> &'static str {
        match self {
            Self::Confirmed => unreachable!(),
            Self::OtherPlaying => "洛雪正在播放其他歌曲，未确认目标歌曲。",
            Self::DifferentVersion => "歌名一致，但歌手或专辑不符，请核对版本。",
            Self::OtherPaused if has_filter => "原曲仍暂停。请核对歌手和专辑，也可以试试只报歌名。",
            Self::OtherPaused => "点歌未成功，洛雪没有切到目标歌曲，原曲仍暂停。",
            Self::TargetPaused => "已找到目标歌曲，但洛雪处于暂停状态。",
            Self::PlayerError => "洛雪报告播放错误，请检查这首歌的音源。",
            Self::OtherError => "洛雪仍报告其他歌曲出错，未确认目标歌曲。",
            Self::Idle => "洛雪没有开始播放，请检查播放器状态。",
            Self::NoResponse => "无法读取洛雪状态，请检查开放 API 和端口。",
        }
    }
}

// Only fixed control names, booleans and numeric targets are safe for diagnostics.
#[derive(Debug)]
enum Control {
    Pause,
    Resume,
    Next,
    Previous,
    Volume(u8),
    Mute(bool),
    Seek(u32),
    Collect(bool),
}

impl Control {
    fn path(&self) -> String {
        match self {
            Self::Pause => "pause".into(),
            Self::Resume => "play".into(),
            Self::Next => "skip-next".into(),
            Self::Previous => "skip-prev".into(),
            Self::Volume(v) => format!("volume?volume={v}"),
            Self::Mute(m) => format!("mute?mute={m}"),
            Self::Seek(t) => format!("seek?offset={t}"),
            Self::Collect(true) => "collect".into(),
            Self::Collect(false) => "uncollect".into(),
        }
    }

    fn delay(&self) -> Duration {
        match self {
            Self::Volume(_) => VOLUME_DELAY,
            Self::Next | Self::Previous => Duration::from_millis(550),
            _ => PLAYER_DELAY,
        }
    }

    fn confirmed(&self, before: &Status, now: &Status) -> Option<String> {
        let text = match self {
            Self::Pause if matches!(now.status, State::Paused) => "音乐已暂停。",
            Self::Resume if matches!(now.status, State::Playing) => "音乐已继续播放。",
            Self::Next | Self::Previous
                if !now.name.is_empty()
                    && !before.same_track(now)
                    && matches!(now.status, State::Playing) =>
            {
                return Some(format!("正在播放{}。", now.name));
            }
            Self::Volume(v) if now.volume == *v => return Some(format!("洛雪音量已设为{v}%。")),
            Self::Mute(m) if now.mute == *m => {
                if *m {
                    "洛雪已静音。"
                } else {
                    "洛雪已取消静音。"
                }
            }
            Self::Seek(t)
                if before.same_track(now) && (now.progress - f64::from(*t)).abs() < 2.0 =>
            {
                return Some(format!("已跳转到第{t}秒。"));
            }
            Self::Collect(c) if before.same_track(now) && now.collect == *c => {
                if *c {
                    "已收藏当前歌曲。"
                } else {
                    "已取消收藏当前歌曲。"
                }
            }
            _ => return None,
        };
        Some(text.into())
    }
}

struct Player {
    client: reqwest::Client,
    port: NonZeroU16,
}

impl Player {
    fn new(port: NonZeroU16, timeout_ms: u64) -> Result<Self, &'static str> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .pool_max_idle_per_host(0)
            .timeout(Duration::from_millis(timeout_ms))
            .build()
            .map_err(|_| {
                log::warn!("lx client_failed");
                UNAVAILABLE
            })?;
        Ok(Self { client, port })
    }

    async fn get(&self, path: &str) -> Result<Vec<u8>, &'static str> {
        let start = Instant::now();
        let operation = path.split('?').next().unwrap_or_default();
        let mut response = self
            .client
            .get(format!("http://127.0.0.1:{}/{path}", self.port))
            .send()
            .await
            .map_err(|e| {
                log::warn!(
                    "lx port={} operation={operation} failed connect={} timeout={} ms={}",
                    self.port,
                    e.is_connect(),
                    e.is_timeout(),
                    start.elapsed().as_millis()
                );
                if e.is_connect() {
                    UNAVAILABLE
                } else {
                    UNCONFIRMED
                }
            })?;
        if response.status() != reqwest::StatusCode::OK {
            log::warn!(
                "lx port={} operation={operation} http={}",
                self.port,
                response.status().as_u16()
            );
            return Err(REJECTED);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| {
            log::warn!("lx operation={operation} response_read_failed");
            UNCONFIRMED
        })? {
            if bytes.len() + chunk.len() > 16384 {
                log::warn!("lx operation={operation} response_too_large");
                return Err(INVALID);
            }
            bytes.extend_from_slice(&chunk);
        }
        log::info!(
            "lx port={} operation={operation} http=200 ms={}",
            self.port,
            start.elapsed().as_millis()
        );
        Ok(bytes)
    }

    async fn status(&self) -> Result<Status, &'static str> {
        let bytes = self
            .get(STATUS)
            .await
            .map_err(|e| if e == UNCONFIRMED { UNAVAILABLE } else { e })?;
        let state: Status = serde_json::from_slice(&bytes).map_err(|_| {
            log::warn!("lx status invalid_json_or_fields");
            INVALID
        })?;
        if state.volume > 100 || state.duration < 0.0 || state.progress < 0.0 {
            log::warn!("lx status invalid_range");
            return Err(INVALID);
        }
        log::info!(
            "lx status state={:?} has_track={} volume={} mute={}",
            state.status,
            !state.name.trim().is_empty(),
            state.volume,
            state.mute
        );
        Ok(state)
    }

    async fn send(&self, control: &Control) -> Result<(), &'static str> {
        log::info!("lx sending control={control:?}");
        if self.get(&control.path()).await? == b"OK" {
            log::info!("lx acknowledged control={control:?}");
            Ok(())
        } else {
            log::warn!("lx unexpected_ack control={control:?}");
            Err(UNCONFIRMED)
        }
    }
}

fn protocol_registered() -> bool {
    RegKey::predef(HKEY_CLASSES_ROOT)
        .open_subkey(r"lxmusic\shell\open\command")
        .and_then(|key| key.get_value::<String, _>(""))
        .is_ok_and(|command| !command.trim().is_empty())
}

pub async fn probe(port: NonZeroU16) -> Result<(), Error> {
    let registered = protocol_registered();
    log::info!("lx probe port={port} protocol_registered={registered}");
    let status = async { Player::new(port, 900)?.status().await }.await;
    match (status, registered) {
        (Ok(_), true) => Ok(()),
        (Ok(_), false) => Err(Error::InvalidResponse(
            "洛雪控制已连接，未检测到点歌和搜索协议。".into(),
        )),
        (Err(e), true) => Err(Error::InvalidResponse(format!(
            "{e}\n已检测到点歌和搜索协议。"
        ))),
        (Err(e), false) => Err(Error::InvalidResponse(format!(
            "{e}\n未检测到点歌和搜索协议。"
        ))),
    }
}

// Only these two routes can reach the OS. Escape the whole JSON payload, including
// quotes, slashes and separators. Do not pass a command line to a shell.
fn scheme(
    action: &MusicAction,
    queue: bool,
) -> Result<(&'static str, serde_json::Value), &'static str> {
    Ok(match action {
        MusicAction::Play {
            name,
            singer,
            album,
        } => {
            let mut song = json!({"name":name.trim(),"playLater":queue});
            if !singer.is_empty() {
                song["singer"] = json!(singer.trim());
            }
            if !album.is_empty() {
                song["albumName"] = json!(album.trim());
            }
            ("searchPlay", song)
        }
        MusicAction::Search { keywords } => ("search", json!({"keywords":keywords.trim()})),
        _ => return Err(REJECTED),
    })
}

fn scheme_url(route: &str, data: &serde_json::Value) -> String {
    let payload = data.to_string();
    format!(
        "lxmusic://music/{route}?data={}",
        utf8_percent_encode(&payload, NON_ALPHANUMERIC)
    )
}

fn launch_uri(url: &str) -> windows::core::Result<bool> {
    unsafe {
        RoInitialize(RO_INIT_MULTITHREADED)?;
    }
    let result = (|| {
        let uri = Uri::CreateUri(&url.into())?;
        Launcher::LaunchUriAsync(&uri)?.get()
    })();
    unsafe { RoUninitialize() }
    result
}

fn open(action: &MusicAction, queue: bool) -> Result<(), &'static str> {
    let (route, data) = scheme(action, queue)?;
    if !protocol_registered() {
        return Err("未注册洛雪音乐协议，请检查洛雪桌面版。");
    }
    let result = launch_uri(&scheme_url(route, &data));
    match result {
        Ok(true) => {
            log::info!("lx scheme route={route} via=launcher accepted queue={queue}");
            Ok(())
        }
        other => {
            log::warn!(
                "lx scheme route={route} via=launcher failed code={:?}",
                other.err().map(|e| e.code().0)
            );
            Err("Windows 未能打开洛雪音乐协议。")
        }
    }
}

type Launch = fn(&MusicAction, bool) -> Result<(), &'static str>;

pub async fn execute(
    steps: Vec<MusicAction>,
    prefs: Preferences,
    cancel: &watch::Sender<()>,
    progress: impl FnMut(usize, usize, &'static str),
) -> Result<String, String> {
    run_plan(steps, prefs, cancel, progress, open).await
}

async fn run_plan(
    steps: Vec<MusicAction>,
    prefs: Preferences,
    cancel: &watch::Sender<()>,
    mut progress: impl FnMut(usize, usize, &'static str),
    launch: Launch,
) -> Result<String, String> {
    if !prefs.allows_music() || cancel.is_closed() {
        return Err(CANCELLED.into());
    }
    let total = steps.len();
    if !(1..=dictapet_rust::tools::MAX_STEPS).contains(&total) {
        return Err(REJECTED.into());
    }
    log::info!(
        "lx execute steps={total} port={} auto_launch={} speak={}",
        prefs.port,
        prefs.auto_launch,
        prefs.speak
    );
    let player = Player::new(prefs.port, 900)?;
    let mut previous_track = None;
    let mut played = false;
    let mut results = Vec::new();
    let mut last_status = None;
    for (index, action) in steps.into_iter().enumerate() {
        tokio::task::yield_now().await;
        if cancel.is_closed() {
            return Err(CANCELLED.into());
        }
        let number = index + 1;
        if matches!(action, MusicAction::Status {}) {
            last_status = Some(index);
        }
        let is_song = matches!(action, MusicAction::Play { .. });
        let queue = is_song && played;
        let label = if queue { "排队" } else { action.label() };
        progress(number, total, label);
        log::info!("lx step={number}/{total} action={label}");
        let result = player
            .apply(
                action,
                cancel,
                prefs.auto_launch,
                queue,
                launch,
                &mut previous_track,
            )
            .await;
        if cancel.is_closed() {
            return Err(CANCELLED.into());
        }
        match result {
            Ok(text) => {
                played |= is_song;
                results.push(text);
            }
            Err(reason) => {
                log::warn!("lx stopped step={number}/{total} completed={index} reason={reason}");
                if total == 1 {
                    return Err(reason.to_owned());
                }
                let skipped = if number < total {
                    "后续未执行。"
                } else {
                    ""
                };
                return Err(format!(
                    "第{number}步{label}未确认，已完成{index}步。{skipped}{reason}"
                ));
            }
        }
    }
    let full = results.join("");
    if full.chars().count() <= 50 || total == 1 {
        return Ok(full);
    }
    // Include the answer to an explicit question even if it wasn't the last step.
    if let Some(i) = last_status {
        return Ok(format!("{total}步已处理。第{}步{}", i + 1, results[i]));
    }
    Ok(format!(
        "已按顺序处理{total}步。{}",
        results.last().unwrap()
    ))
}

impl Player {
    async fn apply(
        &self,
        action: MusicAction,
        cancel: &watch::Sender<()>,
        auto_launch: bool,
        queue: bool,
        launch: Launch,
        previous_track: &mut Option<Status>,
    ) -> Result<String, &'static str> {
        use MusicAction::*;
        if cancel.is_closed() {
            return Err(CANCELLED);
        }
        if matches!(action, Play { .. } | Search { .. }) {
            let before = if !auto_launch || matches!(action, Play { .. }) && !queue {
                match self.status().await {
                    Ok(status) => Some(status),
                    Err(UNAVAILABLE) if auto_launch => None,
                    Err(reason) => return Err(reason),
                }
            } else {
                None
            };
            if cancel.is_closed() {
                return Err(CANCELLED);
            }
            // /play only controls the loaded track. Never use it as a way to
            // select an item from a search page or advance to a queued song.
            let mut resumed = false;
            if let (
                Play {
                    name,
                    singer,
                    album,
                },
                Some(current),
            ) = (&action, &before)
                && !queue
                && current.duration > 0.0
            {
                match current.check_play(name, singer, album) {
                    PlayCheck::Confirmed => {
                        log::info!("lx play confirmed already_playing");
                        let text = format!("正在播放{}。", current.name);
                        *previous_track = before;
                        return Ok(text);
                    }
                    PlayCheck::TargetPaused => {
                        log::info!("lx play matched_loaded_track");
                        self.send(&Control::Resume).await?;
                        resumed = true;
                    }
                    _ => {}
                }
            }
            if !resumed {
                launch(&action, queue)?;
            }
            if queue {
                return Ok("已发送第二首的排队请求。".into());
            }
            if let Play {
                name,
                singer,
                album,
            } = action
            {
                // LX can spend up to 15 s matching a title, then load it.
                let start = Instant::now();
                let mut last = PlayCheck::NoResponse;
                let mut paused_target: Option<crate::lxmusic::Status> = None;
                for ms in [350, 900, 1800, 3200, 5200, 8000, 11500, 15000, 17500] {
                    sleep_until(start + Duration::from_millis(ms)).await;
                    if cancel.is_closed() {
                        return Err(CANCELLED);
                    }
                    let Ok(now) = self.status().await else {
                        last = PlayCheck::NoResponse;
                        paused_target = None;
                        continue;
                    };
                    last = now.check_play(&name, &singer, &album);
                    if last == PlayCheck::Confirmed {
                        log::info!(
                            "lx play confirmed resumed={resumed} ms={}",
                            start.elapsed().as_millis()
                        );
                        let text = format!("正在播放{}。", now.name);
                        *previous_track = Some(now);
                        return Ok(text);
                    }
                    if last == PlayCheck::PlayerError {
                        break;
                    }
                    if !resumed && last == PlayCheck::TargetPaused && now.duration > 0.0 {
                        if ms < 17500 && paused_target.as_ref().is_some_and(|p| p.same_track(&now))
                        {
                            if cancel.is_closed() {
                                return Err(CANCELLED);
                            }
                            log::info!("lx play matched_paused_target");
                            self.send(&Control::Resume).await?;
                            resumed = true;
                        }
                        paused_target = Some(now);
                    } else {
                        paused_target = None;
                    }
                }
                // Search only displays a page. /play would start the old song.
                let has_filter = !singer.is_empty() || !album.is_empty();
                log::warn!("lx play unconfirmed reason={last:?} has_filter={has_filter}");
                return Err(last.failure(has_filter));
            }
            return Ok("已向洛雪发送搜索请求。".into());
        }
        let before = self.status().await?;
        let track_specific = matches!(action, Seek { .. } | Collect { .. } | Pause {} | Resume {});
        if track_specific
            && previous_track
                .as_ref()
                .is_some_and(|expected| !expected.same_track(&before))
        {
            return Err("播放曲目已变化，已停止后续操作。");
        }
        let control = match action {
            Status {} => {
                log::info!("lx status confirmed");
                let text = before.description();
                if previous_track.is_none() && !before.name.trim().is_empty() {
                    *previous_track = Some(before);
                }
                return Ok(text);
            }
            Pause {} => Control::Pause,
            Resume {} => Control::Resume,
            Next {} => Control::Next,
            Previous {} => Control::Previous,
            Volume { mode, percent } => Control::Volume(match mode {
                VolumeMode::Set => percent,
                VolumeMode::Increase => before.volume.saturating_add(percent).min(100),
                VolumeMode::Decrease => before.volume.saturating_sub(percent),
            }),
            Mute { enabled } => Control::Mute(enabled),
            Seek { seconds } => {
                if before.duration <= 0.0 || f64::from(seconds) > before.duration {
                    return Err("无法跳转，请确认歌曲时长和目标时间。");
                }
                Control::Seek(seconds)
            }
            Collect { enabled } => {
                if before.name.trim().is_empty() {
                    return Err("当前没有可收藏的歌曲。");
                }
                Control::Collect(enabled)
            }
            _ => return Err(REJECTED),
        };
        if cancel.is_closed() {
            return Err(CANCELLED);
        }
        self.send(&control).await?;
        // Poll only status. In particular never repeat relative changes.
        for delay in [
            control.delay(),
            Duration::from_millis(350),
            Duration::from_millis(850),
        ] {
            sleep(delay).await;
            if cancel.is_closed() {
                return Err(CANCELLED);
            }
            let Ok(after) = self.status().await else {
                continue;
            };
            if let Some(text) = control.confirmed(&before, &after) {
                log::info!("lx confirmed control={control:?}");
                if track_specific && !before.name.trim().is_empty() && !before.same_track(&after) {
                    return Err("播放曲目已变化，已停止后续操作。");
                }
                if track_specific || matches!(control, Control::Next | Control::Previous) {
                    *previous_track = Some(after);
                } else if previous_track.is_none() && !before.name.trim().is_empty() {
                    // Volume and mute do not select a new track. A subsequent
                    // "collect it" still refers to the one we started with.
                    *previous_track = Some(before);
                }
                return Ok(text);
            }
        }
        log::warn!("lx unconfirmed control={control:?}");
        Err(UNCONFIRMED)
    }
}

// A recording owns its restore operation even if the job is cancelled while
// the player is acknowledging the change. Restoration never launches LX Music.
pub struct Adjustment {
    player: Player,
    before: Status,
    temporary: Control,
    ready: Instant,
}

impl Adjustment {
    pub async fn begin(prefs: Preferences, cancel: &watch::Sender<()>) -> Option<Self> {
        if !prefs.lxmusic || prefs.recording == Recording::Ignore || cancel.is_closed() {
            return None;
        }
        let player = Player::new(prefs.port, 220).ok()?;
        let before = player.status().await.ok()?;
        if !matches!(before.status, State::Playing) || cancel.is_closed() {
            log::info!(
                "lx adjust skipped state={:?} cancelled={}",
                before.status,
                cancel.is_closed()
            );
            return None;
        }
        let temporary = match prefs.recording {
            Recording::Lower if before.volume > TEMP_VOLUME => Control::Volume(TEMP_VOLUME),
            Recording::Pause if !before.name.trim().is_empty() => Control::Pause,
            _ => {
                log::info!("lx adjust skipped reason=no_change_needed");
                return None;
            }
        };
        log::info!("lx adjust temporary={temporary:?}");
        match player.send(&temporary).await {
            Ok(()) | Err(UNCONFIRMED) => {}
            _ => return None,
        }
        let ready = Instant::now() + temporary.delay();
        Some(Self {
            player,
            before,
            temporary,
            ready,
        })
    }

    pub async fn restore(self) -> Option<Instant> {
        log::info!("lx restore start temporary={:?}", self.temporary);
        if matches!(self.temporary, Control::Volume(_)) {
            // A manual volume change just before stop may still be pending.
            sleep(VOLUME_DELAY).await;
        } else {
            sleep_until(self.ready).await;
        }
        let now = self.player.status().await.ok()?;
        let undo = match self.temporary {
            Control::Volume(v) if now.volume == v => Control::Volume(self.before.volume),
            Control::Pause
                if matches!(now.status, State::Paused) && self.before.same_track(&now) =>
            {
                Control::Resume
            }
            _ => {
                log::info!(
                    "lx restore skipped reason=state_changed same_track={}",
                    self.before.same_track(&now)
                );
                return None;
            }
        };
        if self.player.send(&undo).await.is_err() {
            log::warn!("lx restore unconfirmed");
        }
        Some(Instant::now() + undo.delay())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MusicAction::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
        time::timeout,
    };

    fn song(name: &str) -> MusicAction {
        Play {
            name: name.into(),
            singer: "YOASOBI".into(),
            album: String::new(),
        }
    }

    fn state(name: &str, volume: u8, collected: bool) -> (&'static str, String) {
        (
            STATUS,
            json!({
                "status":"playing","name":name,"singer":"yoasobi","albumName":"",
                "duration":180,"progress":4,"volume":volume,"mute":false,"collect":collected
            })
            .to_string(),
        )
    }

    fn no_launch(_: &MusicAction, _: bool) -> Result<(), &'static str> {
        panic!("unexpected launch")
    }

    #[test]
    fn windows_uri_preserves_one_json_payload_without_launching_lx() {
        let action = Play {
            name: "明天，你好 & = ? # % \"".into(),
            singer: "A/B".into(),
            album: String::new(),
        };
        let (route, data) = scheme(&action, false).unwrap();
        let url = scheme_url(route, &data);
        unsafe { RoInitialize(RO_INIT_MULTITHREADED).unwrap() };
        let canonical = Uri::CreateUri(&url.into()).and_then(|uri| uri.AbsoluteUri());
        unsafe { RoUninitialize() };
        let uri = canonical.unwrap().to_string();
        let encoded = uri
            .strip_prefix("lxmusic://music/searchPlay?data=")
            .unwrap();
        assert!(!encoded.contains(['&', '=', '?', '#']));
        let decoded = percent_encoding::percent_decode_str(encoded)
            .decode_utf8()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&decoded).unwrap(),
            data
        );
    }

    #[tokio::test]
    #[ignore = "requires a running desktop LX, changes the visible search"]
    async fn live_search_page() {
        let player = Player::new(Preferences::default().port, 900).unwrap();
        let before = player.status().await.unwrap();
        let keywords = std::env::var("DICTAPET_SEARCH_TEST").unwrap_or_else(|_| "晴天".into());
        open(&Search { keywords }, false).unwrap();
        sleep(Duration::from_secs(2)).await;
        assert!(before.same_track(&player.status().await.unwrap()));
    }

    #[tokio::test]
    #[ignore = "diagnostic for a running LX, intentionally nonexistent track"]
    async fn live_missing_track() {
        let player = Player::new(Preferences::default().port, 900).unwrap();
        let before = player.status().await.unwrap();
        assert!(matches!(before.status, State::Paused));
        open(&song("DictaPet-probe-76431f9a"), false).unwrap();
        sleep(Duration::from_secs(17)).await;
        let after = player.status().await.unwrap();
        assert!(before.same_track(&after) && matches!(after.status, State::Paused));
    }

    #[tokio::test]
    #[ignore = "requires an already loaded, paused library track; briefly resumes muted"]
    async fn live_loaded_track() {
        let prefs = Preferences {
            enabled: true,
            lxmusic: true,
            ..Default::default()
        };
        let player = Player::new(prefs.port, 900).unwrap();
        let before = player.status().await.unwrap();
        assert!(
            matches!(before.status, State::Paused)
                && before.progress > 0.0
                && before.duration - before.progress > 10.0
        );
        assert!(!before.name.is_empty());
        let target = Play {
            name: before.name.clone(),
            singer: before.singer.clone(),
            album: before.album_name.clone(),
        };
        let (cancel, _receiver) = watch::channel(());
        if !before.mute {
            player.send(&Control::Mute(true)).await.unwrap();
            sleep(VOLUME_DELAY).await;
        }
        let result = async {
            let muted = player.status().await?;
            if !muted.mute || !before.same_track(&muted) || !matches!(muted.status, State::Paused) {
                return Err(String::from("state changed"));
            }
            let mut steps = 0;
            let reply = run_plan(
                vec![target, MusicAction::Status {}, Pause {}],
                prefs,
                &cancel,
                |i, n, label| {
                    steps += 1;
                    eprintln!("{i}/{n} {label}");
                },
                no_launch,
            )
            .await?;
            let after = player.status().await?;
            eprintln!(
                "observed {:?}, before={} after={}",
                after.status, before.progress, after.progress
            );
            Ok(steps == 3
                && reply.contains("正在播放")
                && matches!(after.status, State::Paused)
                && after.progress > before.progress
                && after.same_track(&before))
        }
        .await;
        let now = player.status().await.unwrap();
        if now.same_track(&before) && now.mute {
            if matches!(now.status, State::Playing) {
                player.send(&Control::Pause).await.unwrap();
                sleep(PLAYER_DELAY).await;
            }
            if now.progress > before.progress && now.progress - before.progress < 5.0 {
                let _ = player
                    .get(&format!("seek?offset={:.3}", before.progress))
                    .await;
                sleep(PLAYER_DELAY).await;
            }
            if !before.mute {
                player.send(&Control::Mute(false)).await.unwrap();
            }
        }
        assert_eq!(result, Ok(true));
    }

    // A fixed request script catches duplicate writes and stale status reuse.
    async fn simulate(
        steps: Vec<MusicAction>,
        script: Vec<(&'static str, String)>,
        launch: Launch,
    ) -> (Result<String, String>, Vec<&'static str>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let prefs = Preferences {
            enabled: true,
            lxmusic: true,
            auto_launch: true,
            port: listener.local_addr().unwrap().port().try_into().unwrap(),
            ..Default::default()
        };
        let server = tokio::spawn(async move {
            for (path, body) in script {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                let mut line = String::new();
                socket.read_line(&mut line).await.unwrap();
                assert_eq!(line, format!("GET /{path} HTTP/1.1\r\n"));
                loop {
                    line.clear();
                    assert!(socket.read_line(&mut line).await.unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let (cancel, _receiver) = watch::channel(());
        let total = steps.len();
        let mut labels = Vec::new();
        let progress = |i, n, label| {
            assert_eq!((i, n), (labels.len() + 1, total));
            labels.push(label);
        };
        let result = run_plan(steps, prefs, &cancel, progress, launch).await;
        timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
        (result, labels)
    }

    #[tokio::test]
    async fn volume_then_play_then_collect_waits_for_the_right_song() {
        let (reply, labels) = simulate(
            vec![
                Volume {
                    mode: VolumeMode::Set,
                    percent: 30,
                },
                song("群青"),
                Collect { enabled: true },
            ],
            vec![
                state("A", 50, false),
                ("volume?volume=30", "OK".into()),
                state("A", 30, false),
                state("A", 30, false),
                state("群青", 30, false),
                state("群青", 30, false),
                ("collect", "OK".into()),
                state("群青", 30, true),
            ],
            |action, queue| {
                let (route, data) = scheme(action, queue)?;
                assert_eq!(route, "searchPlay");
                assert_eq!(
                    data,
                    json!({"name":"群青","singer":"YOASOBI","playLater":false})
                );
                Ok(())
            },
        )
        .await;
        let reply = reply.unwrap();
        assert_eq!(labels, ["调音量", "点歌", "收藏"]);
        assert_eq!(reply, "洛雪音量已设为30%。正在播放群青。已收藏当前歌曲。");
    }

    #[tokio::test]
    async fn search_then_play_confirms_punctuation_before_collecting() {
        let plan = dictapet_rust::tools::prepare(
            "帮我搜索明天你好然后播放，再收藏",
            vec![song("明天你好"), Collect { enabled: true }],
        )
        .unwrap();
        let (reply, labels) = simulate(
            plan,
            vec![
                state("上一首", 30, false),
                state("明天，你好", 30, false),
                state("明天，你好", 30, false),
                ("collect", "OK".into()),
                state("明天，你好", 30, true),
            ],
            |action, queue| {
                let (route, data) = scheme(action, queue)?;
                assert_eq!(route, "searchPlay");
                assert_eq!(data, json!({"name":"明天你好","playLater":false}));
                Ok(())
            },
        )
        .await;
        let reply = reply.unwrap();
        assert_eq!(labels, ["点歌", "收藏"]);
        assert!(reply.contains("正在播放明天，你好") && reply.contains("已收藏"));
    }

    #[test]
    fn punctuation_only_differences_do_not_erase_versions_or_artists() {
        let mut status: crate::lxmusic::Status =
            serde_json::from_str(&state("明天，你好", 30, false).1).unwrap();
        assert_eq!(status.check_play("明天你好", "", ""), PlayCheck::Confirmed);
        assert_eq!(
            status.check_play("明天, 你好", "其他", ""),
            PlayCheck::DifferentVersion
        );
        assert_eq!(
            status.check_play("明天你好", "", "其他"),
            PlayCheck::DifferentVersion
        );
        assert_eq!(status.check_play("明天", "", ""), PlayCheck::OtherPlaying);
        status.name = "明天你好 (Live)".into();
        assert_eq!(
            status.check_play("明天你好", "", ""),
            PlayCheck::OtherPlaying
        );
    }

    #[tokio::test]
    async fn relative_steps_read_new_volume_and_clamp_targets() {
        let (reply, _) = simulate(
            vec![
                Volume {
                    mode: VolumeMode::Increase,
                    percent: 10,
                },
                Volume {
                    mode: VolumeMode::Decrease,
                    percent: 25,
                },
            ],
            vec![
                state("A", 95, false),
                ("volume?volume=100", "OK".into()),
                state("A", 100, false),
                state("A", 80, false),
                ("volume?volume=55", "OK".into()),
                state("A", 55, false),
            ],
            no_launch,
        )
        .await;
        let reply = reply.unwrap();
        assert!(reply.ends_with("55%。"));
    }

    #[tokio::test]
    async fn failed_or_unconfirmed_control_stops_before_launch() {
        for ack in ["NO", "OK"] {
            let mut script = vec![state("A", 30, false), ("pause", ack.into())];
            if ack == "OK" {
                script.extend((0..3).map(|_| state("A", 30, false)));
            }
            let (reply, labels) = simulate(vec![Pause {}, song("群青")], script, no_launch).await;
            let reply = reply.unwrap_err();
            assert_eq!(labels, ["暂停"]);
            assert!(reply.contains("第1步暂停未确认") && reply.contains("后续未执行"));
        }
    }

    #[tokio::test]
    async fn unconfirmed_song_never_triggers_collection() {
        let (reply, labels) = simulate(
            vec![song("群青"), Collect { enabled: true }],
            vec![state("A", 30, false); 10],
            |action, _| {
                assert!(matches!(action, Play { .. }));
                Ok(())
            },
        )
        .await;
        let reply = reply.unwrap_err();
        assert_eq!(labels, ["点歌"]);
        assert!(reply.contains("未确认目标歌曲") && reply.contains("后续未执行"));
        assert!(reply.chars().count() <= 50);
    }

    #[tokio::test]
    async fn unchanged_paused_track_never_opens_search_resumes_or_collects() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SENT: AtomicUsize = AtomicUsize::new(0);
        let (path, status) = state("原曲", 100, false);
        let status = status.replace("playing", "paused");
        let plan = dictapet_rust::tools::prepare(
            "先搜索群青，再播放它，最后收藏。",
            vec![song("群青"), Collect { enabled: true }],
        )
        .unwrap();
        let (reply, labels) = simulate(plan, vec![(path, status); 10], |action, queue| {
            let (route, data) = scheme(action, queue)?;
            assert_eq!(SENT.fetch_add(1, Ordering::SeqCst), 0);
            assert_eq!(route, "searchPlay");
            assert_eq!(data, json!({"name":"群青","playLater":false}));
            Ok(())
        })
        .await;
        let reply = reply.unwrap_err();
        assert_eq!(SENT.load(Ordering::SeqCst), 1);
        assert_eq!(labels, ["点歌"]);
        assert!(
            reply.contains("仍暂停") && !reply.contains("搜索请求") && reply.contains("后续未执行")
        );
        assert!(reply.chars().count() <= 50);
    }

    #[test]
    fn distinguishes_wrong_version_pause_and_playback_errors() {
        let mut status: crate::lxmusic::Status =
            serde_json::from_str(&state("群青", 30, false).1).unwrap();
        assert_eq!(
            status.check_play("群青", "YOASOBI", ""),
            PlayCheck::Confirmed
        );
        assert_eq!(
            status.check_play("群青", "其他", ""),
            PlayCheck::DifferentVersion
        );
        assert_eq!(
            status.check_play("群青", "", "现场版"),
            PlayCheck::DifferentVersion
        );
        status.status = State::Paused;
        assert_eq!(status.check_play("群青", "", ""), PlayCheck::TargetPaused);
        assert_eq!(status.check_play("其他", "", ""), PlayCheck::OtherPaused);
        status.status = State::Error;
        assert_eq!(status.check_play("群青", "", ""), PlayCheck::PlayerError);
    }

    #[tokio::test]
    async fn explicit_status_is_kept_in_long_feedback() {
        let (reply, labels) = simulate(
            vec![
                MusicAction::Status {},
                Volume {
                    mode: VolumeMode::Set,
                    percent: 80,
                },
            ],
            vec![
                state("歌曲名称示例", 30, false),
                state("歌曲名称示例", 30, false),
                ("volume?volume=80", "OK".into()),
                state("歌曲名称示例", 80, false),
            ],
            no_launch,
        )
        .await;
        let reply = reply.unwrap();
        assert_eq!(labels, ["查询", "调音量"]);
        assert!(
            reply.contains("歌曲名称示例") && reply.contains("30%") && reply.contains("yoasobi")
        );
    }

    #[tokio::test]
    async fn changed_track_prevents_collect_and_followup() {
        let (reply, labels) = simulate(
            vec![song("群青"), Collect { enabled: true }, Next {}],
            vec![
                state("A", 30, false),
                state("群青", 30, false),
                state("B", 30, false),
            ],
            |_, _| Ok(()),
        )
        .await;
        let reply = reply.unwrap_err();
        assert_eq!(labels, ["点歌", "收藏"]);
        assert!(reply.contains("已完成1步") && reply.contains("曲目已变化"));
    }

    #[tokio::test]
    async fn track_change_during_volume_never_collects_the_replacement() {
        let (reply, labels) = simulate(
            vec![
                Volume {
                    mode: VolumeMode::Set,
                    percent: 30,
                },
                Collect { enabled: true },
            ],
            vec![
                state("A", 50, false),
                ("volume?volume=30", "OK".into()),
                state("B", 30, false),
                state("B", 30, false),
            ],
            no_launch,
        )
        .await;
        let reply = reply.unwrap_err();
        assert_eq!(labels, ["调音量", "收藏"]);
        assert!(reply.contains("已完成1步") && reply.contains("曲目已变化"));
    }

    #[tokio::test]
    async fn stale_error_and_loading_state_do_not_end_the_new_song_request() {
        let (path, old) = state("A", 30, false);
        let (_, new) = state("B", 30, false);
        let (reply, labels) = simulate(
            vec![song("B"), Collect { enabled: true }],
            vec![
                (path, old.clone()),
                (path, old.replace("playing", "error")),
                (path, new.replace("\"duration\":180", "\"duration\":0")),
                (path, new.clone()),
                (path, new),
                ("collect", "OK".into()),
                state("B", 30, true),
            ],
            |_, _| Ok(()),
        )
        .await;
        let reply = reply.unwrap();
        assert_eq!(labels, ["点歌", "收藏"]);
        assert!(reply.contains("正在播放B") && reply.contains("已收藏"));
    }

    #[tokio::test]
    async fn only_the_second_song_is_queued() {
        let (reply, labels) = simulate(
            vec![song("群青"), song("B")],
            vec![state("A", 30, false), state("群青", 30, false)],
            |action, queue| {
                let (_, data) = scheme(action, queue)?;
                assert_eq!(data["playLater"], data["name"] == "B");
                Ok(())
            },
        )
        .await;
        let reply = reply.unwrap();
        assert_eq!(labels, ["点歌", "排队"]);
        assert!(reply.contains("排队请求"));
    }

    #[tokio::test]
    async fn disabled_or_cancelled_plan_has_no_side_effects() {
        let (cancel, receiver) = watch::channel(());
        let mut prefs = Preferences {
            lxmusic: true,
            auto_launch: true,
            ..Default::default()
        };
        let progress = |_, _, _| panic!("unexpected step");
        assert_eq!(
            run_plan(vec![song("A")], prefs, &cancel, progress, no_launch).await,
            Err(CANCELLED.into())
        );
        prefs.enabled = true;
        drop(receiver);
        assert_eq!(
            run_plan(vec![song("A")], prefs, &cancel, progress, no_launch).await,
            Err(CANCELLED.into())
        );
    }
}
