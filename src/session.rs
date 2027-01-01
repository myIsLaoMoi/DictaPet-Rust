//! The audio driver runs in a short-lived process. Only the parent can upload.
use crate::{diagnostics, lxmusic, playback, store};
use cpal::{
    SampleFormat as F,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use dictapet_rust::tools::{MusicAction, VolumeMode};
use dictapet_rust::{Error, chat, resample_mono, transcribe, validate_capture, wav_bytes};
use std::{
    io::{Read, Write},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{oneshot, watch},
    time::timeout,
};
const DEVICE: &str = "无法使用麦克风。请检查默认输入设备和麦克风权限后重试。";
const STOPPED: &str = "录音进程已中断，请检查音频设备后重试。";
const SHORT: &str = "录音太短，请点击桌宠开始说话，说完后再点一次。";
const QUIET: &str = "没有检测到声音，请检查麦克风是否静音。";
const MAX: usize = 118 * 16000 * 2 + 44;

fn stream<T: cpal::SizedSample>(
    d: &cpal::Device,
    cfg: &cpal::StreamConfig,
    samples: Arc<Mutex<Vec<i16>>>,
    failure: Arc<AtomicBool>,
) -> Result<cpal::Stream, u8>
where
    f32: cpal::FromSample<T>,
{
    let ch = cfg.channels as usize;
    let cap = cfg.sample_rate.0 as usize * 118;
    let flag = failure.clone();
    d.build_input_stream(
        cfg,
        move |buf: &[T], _| {
            let Ok(mut pcm) = samples.lock() else {
                flag.store(true, Ordering::Relaxed);
                return;
            };
            let remain = cap.saturating_sub(pcm.len());
            for frame in buf.chunks_exact(ch).take(remain) {
                let v = frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / ch as f32;
                pcm.push((v * 32768.).round() as i16)
            }
        },
        move |_| failure.store(true, Ordering::Relaxed),
        None,
    )
    .map_err(|_| b'E')
}
fn capture(simulated: bool) -> Result<(), u8> {
    let mut start = [0; 1];
    std::io::stdin().read_exact(&mut start).map_err(|_| b'E')?;
    let chat = start[0] == b'J';
    if !chat && start[0] != b'R' {
        return Err(b'E');
    }
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let mut cmd = [0; 1];
            let _ = std::io::stdin().read_exact(&mut cmd);
            let _ = tx.send(cmd[0]);
        })
        .map_err(|_| b'E')?;
    let samples = Arc::new(Mutex::new(Vec::new()));
    let failure = Arc::new(AtomicBool::new(false));
    let (rate, mic) = if simulated {
        (16000, None)
    } else {
        let d = cpal::default_host().default_input_device().ok_or(b'E')?;
        let config = d.default_input_config().map_err(|_| b'E')?;
        let cfg = config.config();
        let rate = cfg.sample_rate.0;
        log::info!(
            "capture device rate={rate} channels={} format={:?}",
            cfg.channels,
            config.sample_format()
        );
        if !(8000..=192000).contains(&rate) || !(1..=32).contains(&cfg.channels) {
            return Err(b'E');
        }
        samples
            .lock()
            .map_err(|_| b'E')?
            .try_reserve_exact(rate as usize * 118)
            .map_err(|_| b'E')?;
        macro_rules! open {
            ($t:ty) => {
                stream::<$t>(&d, &cfg, samples.clone(), failure.clone())?
            };
        }
        let mic = match config.sample_format() {
            F::F32 => open!(f32),
            F::I16 => open!(i16),
            F::I32 => open!(i32),
            F::U16 => open!(u16),
            F::F64 => open!(f64),
            F::I24 => open!(cpal::I24),
            _ => return Err(b'E'),
        };
        mic.play().map_err(|_| b'E')?;
        (rate, Some(mic))
    };
    signal(b'R')?;
    let begin = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_millis(30)) {
            Ok(b'S') => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            _ => return Err(b'E'),
        }
        if failure.load(Ordering::Relaxed) {
            return Err(b'E');
        }
        if begin.elapsed() >= Duration::from_secs(if simulated && !chat { 2 } else { 118 }) {
            if chat {
                // Never submit a chat question without a manual stop.
                return Err(b'L');
            }
            break;
        }
    }
    signal(b'F')?;
    drop(mic);
    if failure.load(Ordering::Relaxed) {
        return Err(b'E');
    }
    let pcm = if simulated {
        vec![1024; 16000]
    } else {
        std::mem::take(&mut *samples.lock().map_err(|_| b'E')?)
    };
    validate_capture(&pcm, rate).map_err(|_| b'T')?;
    if pcm.iter().all(|x| x.unsigned_abs() < 12) {
        return Err(b'Q');
    }
    let out = if rate == 16000 {
        pcm
    } else {
        resample_mono(&pcm, rate).map_err(|_| b'E')?
    };
    let wav = wav_bytes(&out).map_err(|_| b'E')?;
    std::io::stdout().write_all(&wav).map_err(|_| b'E')
}
fn signal(b: u8) -> Result<(), u8> {
    let mut o = std::io::stdout();
    o.write_all(&[b]).and_then(|_| o.flush()).map_err(|_| b'E')
}
pub fn child(simulated: bool) {
    log::info!("capture start simulated={simulated}");
    if let Err(e) = capture(simulated) {
        log::warn!(
            "capture stopped reason={}",
            match e {
                b'T' => "too_short",
                b'Q' => "silence",
                b'L' => "time_limit",
                _ => "device_or_pipe",
            }
        );
        let _ = signal(e);
    } else {
        log::info!("capture delivered");
    }
}
pub enum Event {
    Ready,
    Processing,
    Thinking,
    Music(usize, usize, &'static str),
    // A player failure can still be read aloud. Keep its outcome separate
    // from whether synthesis and audio playback succeed.
    Answer(Result<String, String>),
    Speaking,
    Authenticated(bool),
    Done(Result<String, String>),
}
pub struct Job {
    pub events: mpsc::Receiver<Event>,
    stop: Option<oneshot::Sender<()>>,
    // Dropping the receiver cancels the job, including pending tool calls.
    _cancel: watch::Receiver<()>,
}

// Each session uses its own runtime. Hand off the player only after cleanup,
// allowing LX time to publish a restored volume before another session reads it.
static RECORDING: tokio::sync::Mutex<Option<tokio::time::Instant>> =
    tokio::sync::Mutex::const_new(None);

impl Job {
    pub fn wait_for_restore() {
        drop(RECORDING.blocking_lock());
    }
    pub fn stop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
    pub fn start(
        demo: bool,
        chat: bool,
        prefs: store::ChatPrefs,
        trace: bool,
    ) -> std::io::Result<Self> {
        let (tx, events) = mpsc::channel();
        let (stop, rx) = oneshot::channel();
        let (abort, cancel) = watch::channel(());
        // Every job has a private receiver. Dropping it also prevents late delivery to a new recording.
        std::thread::Builder::new()
            .name("dictapet-session".into())
            .spawn(move || {
                let id = diagnostics::start_task();
                let mode = if chat { "chat" } else { "transcription" };
                let tools = prefs.tools;
                log::info!("session start mode={mode} demo={demo} tools={} lxmusic={} recording={:?} music_allowed={}",
                    tools.enabled, tools.lxmusic, tools.recording, chat && !demo && tools.allows_music());
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    log::error!("session runtime_failed");
                    return;
                };
                rt.block_on(async {
                    let mut handoff = tokio::select! {biased;
                        _ = abort.closed() => {
                            log::info!("session cancelled stage=waiting");
                            return;
                        },
                        guard = RECORDING.lock() => guard,
                    };
                    let adjustment = if demo {
                        None
                    } else {
                        if let Some(ready) = handoff.take() {
                            tokio::time::sleep_until(ready).await;
                        }
                        lxmusic::Adjustment::begin(prefs.tools, &abort).await
                    };
                    let captured = tokio::select! {biased;
                        _ = abort.closed() => None,
                        wav = record(id, demo, &tx, rx, chat) => Some(wav),
                    };
                    // Never cancel this phase. It also runs if the mic failed to open.
                    if let Some(change) = adjustment {
                        *handoff = change.restore().await;
                    }
                    drop(handoff);
                    let Some(wav) = captured else {
                        log::info!("session cancelled stage=capture");
                        return;
                    };
                    match &wav {
                        Ok(data) => log::info!("recording ready duration_ms={}", (data.len() - 44) / 32),
                        // Only fixed local recording errors can reach here.
                        Err(reason) => log::warn!("recording failed reason={reason}"),
                    }
                    tokio::select! {biased;
                        _ = abort.closed() => log::info!("session cancelled stage=processing"),
                        result = run(demo, &tx, wav, chat.then_some(prefs), &abort, trace) => {
                            let ok = result.is_ok();
                            let delivered = tx.send(Event::Done(result)).is_ok();
                            log::info!("session finish reply_ok={ok} delivered={delivered}");
                        }
                    }
                });
                rt.shutdown_timeout(Duration::from_secs(1));
            })?;
        Ok(Job {
            events,
            stop: Some(stop),
            _cancel: cancel,
        })
    }
}
async fn record(
    id: u64,
    demo: bool,
    tx: &mpsc::Sender<Event>,
    rx: oneshot::Receiver<()>,
    chat: bool,
) -> Result<Vec<u8>, String> {
    let mut child = tokio::process::Command::new(std::env::current_exe().map_err(|_| STOPPED)?)
        .arg(if demo {
            "--simulate-capture"
        } else {
            "--capture"
        })
        .arg(id.to_string())
        .env_remove("DEEPSEEK_API_KEY")
        .creation_flags(0x08000000)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| STOPPED)?;
    let mut input = child.stdin.take().ok_or(STOPPED)?;
    let mut output = child.stdout.take().ok_or(STOPPED)?;
    input
        .write_u8(if chat { b'J' } else { b'R' })
        .await
        .map_err(|_| STOPPED)?;
    if !matches!(
        timeout(Duration::from_secs(10), output.read_u8()).await,
        Ok(Ok(b'R'))
    ) {
        return Err(DEVICE.into());
    }
    tx.send(Event::Ready).map_err(|_| STOPPED)?;
    log::info!("recording started");
    let status = tokio::select! {
    _=rx=>{
    log::info!("recording stop_requested");
    let _=input.write_u8(b'S').await;
    timeout(Duration::from_secs(5),output.read_u8()).await
    },
    code=timeout(Duration::from_secs(122),output.read_u8())=>code,
    };
    if matches!(status, Ok(Ok(b'L'))) {
        return Err("录音已达 118 秒，本次聊天未发送。请重新提问。".into());
    }
    if !matches!(status, Ok(Ok(b'F'))) {
        return Err(STOPPED.into());
    }
    tx.send(Event::Processing).map_err(|_| STOPPED)?;
    let mut wav = Vec::new();
    timeout(Duration::from_secs(15), async {
        output.take(MAX as u64 + 1).read_to_end(&mut wav).await?;
        child.wait().await
    })
    .await
    .map_err(|_| STOPPED)?
    .map_err(|_| STOPPED)?
    .success()
    .then_some(())
    .ok_or(STOPPED)?;
    match wav.as_slice() {
        b"T" if chat => return Err("录音太短，请重新提问。".into()),
        b"T" => return Err(SHORT.into()),
        b"Q" => return Err(QUIET.into()),
        _ => {}
    }
    if wav.len() > MAX || wav.len() < 8044 || &wav[..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return Err(STOPPED.into());
    }
    Ok(wav)
}

// Only the local error bubble receives the transcript and the proposed actions.
// Never include them in the spoken failure message or ordinary logs.
fn music_steps(steps: &[MusicAction]) -> String {
    steps
        .iter()
        .map(|step| match step {
            MusicAction::Play { name, singer, .. } if !singer.is_empty() => {
                format!("播放{singer}的《{name}》")
            }
            MusicAction::Play { name, .. } => format!("播放《{name}》"),
            MusicAction::Search { keywords } => format!("搜索「{keywords}」"),
            MusicAction::Seek { seconds } => format!("跳到第{seconds}秒"),
            MusicAction::Volume { mode, percent } => {
                let direction = match mode {
                    VolumeMode::Set => "调到",
                    VolumeMode::Increase => "调高",
                    VolumeMode::Decrease => "调低",
                };
                format!("音量{direction}{percent}%")
            }
            _ => step.label().to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" → ")
}

fn music_issue(reason: &str, question: &str, source: &str, actions: &str) -> String {
    let mut words = question.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((i, _)) = words.char_indices().nth(96) {
        words.truncate(i);
        words.push('…');
    }
    format!("{reason}\r\n听到「{words}」\r\n{source}「{actions}」")
}

fn music_feedback(
    result: Result<String, String>,
    question: &str,
    actions: &str,
) -> (chat::Reply, Result<String, String>) {
    let spoken = chat::Reply::feedback(result.as_deref().unwrap_or_else(|e| e));
    let display = result
        .map(|text| text.chars().filter(|c| !c.is_control()).collect())
        .map_err(|reason| music_issue(&reason, question, "本机计划", actions));
    (spoken, display)
}

async fn run(
    demo: bool,
    tx: &mpsc::Sender<Event>,
    wav: Result<Vec<u8>, String>,
    prefs: Option<store::ChatPrefs>,
    cancel: &watch::Sender<()>,
    trace: bool,
) -> Result<String, String> {
    let wav = wav?;
    if demo {
        tokio::time::sleep(Duration::from_millis(550)).await;
        if prefs.is_some() {
            tx.send(Event::Thinking).map_err(|_| STOPPED)?;
            tokio::time::sleep(Duration::from_millis(400)).await;
            let reply = String::from("你好！本次离线演示结束后，麦克风会保持关闭。");
            tx.send(Event::Answer(Ok(reply.clone())))
                .map_err(|_| STOPPED)?;
            tx.send(Event::Speaking).map_err(|_| STOPPED)?;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            return Ok(reply);
        }
        return Ok("这是一条离线演示文本。你可以在这里编辑文字，按 Esc 关闭气泡。".into());
    }
    let (_, key) = store::resolve().map_err(|e| {
        log::warn!("credential read_failed kind={:?}", e.kind());
        "无法读取本机凭据，请检查凭据管理器。"
    })?;
    tokio::task::yield_now().await;
    let response = transcribe(&key, wav).await;
    if response.is_ok() || matches!(response, Err(Error::Unauthorized)) {
        let _ = tx.send(Event::Authenticated(response.is_ok()));
    }
    let question = response.map_err(|e| {
        log::warn!("asr failed reason={}", e.category());
        e.user_message().to_owned()
    })?;
    log::info!("asr recognized chars={}", question.chars().count());
    let Some(prefs) = prefs else {
        return Ok(question);
    };
    let trace = trace && prefs.tools.allows_music();
    if trace {
        diagnostics::detail("asr", &question, &key);
    }
    tx.send(Event::Thinking).map_err(|_| STOPPED)?;
    let on_error = |stage: &'static str, e: Error| {
        log::warn!("{stage} failed reason={}", e.category());
        if e == Error::Unauthorized {
            let _ = tx.send(Event::Authenticated(false));
        }
        e.user_message().to_owned()
    };
    tokio::task::yield_now().await;
    let answer = chat::answer(
        &key,
        &question,
        &store::chat_prompt(),
        &prefs.style,
        prefs.tools,
    )
    .await
    .map_err(|e| on_error("chat", e))?;
    let (reply, outcome) = match answer {
        chat::Answer::Text(reply) => {
            let outcome = Ok(reply.text().to_owned());
            (reply, outcome)
        }
        chat::Answer::Music(steps) => {
            tx.send(Event::Music(1, 1, "核对指令"))
                .map_err(|_| STOPPED)?;
            if trace {
                diagnostics::detail("model", &steps, &key);
            }
            let proposed = music_steps(&steps);
            let plan = dictapet_rust::tools::prepare(&question, steps)
                .map_err(|e| music_issue(&on_error("plan", e), &question, "模型建议", &proposed))?;
            if trace {
                diagnostics::detail("plan", &plan, &key);
            }
            let actions = music_steps(&plan);
            let result = lxmusic::execute(plan, prefs.tools, cancel, |i, n, label| {
                let _ = tx.send(Event::Music(i, n, label));
            })
            .await
            .inspect_err(|reason| log::warn!("music failed reason={reason}"));
            let (reply, result) = music_feedback(result, &question, &actions);
            if !prefs.tools.speak {
                log::info!("tts skipped reason=music_feedback_disabled");
                return result;
            }
            (reply, result)
        }
    };
    tx.send(Event::Answer(outcome.clone()))
        .map_err(|_| STOPPED)?;
    tokio::task::yield_now().await;
    let pcm = chat::synthesize(&key, &reply, prefs.voice)
        .await
        .map_err(|e| on_error("tts", e))?;
    log::info!(
        "tts synthesized duration_ms={}",
        pcm.len() * 1000 / chat::SAMPLE_RATE as usize
    );
    tx.send(Event::Speaking).map_err(|_| STOPPED)?;
    tokio::task::yield_now().await;
    playback::play(pcm)
        .await
        .inspect_err(|_| log::warn!("playback failed"))?;
    log::info!("playback completed");
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_errors_keep_diagnostics_local_and_success_keeps_the_full_display() {
        let actions = music_steps(&[
            MusicAction::Play {
                name: "明天你好".into(),
                singer: "牛奶咖啡".into(),
                album: String::new(),
            },
            MusicAction::Collect { enabled: true },
        ]);
        assert_eq!(actions, "播放牛奶咖啡的《明天你好》 → 收藏");
        let question = "帮我搜一下\r\n明天你好然后播放并收藏";
        let (spoken, display) = music_feedback(Err("洛雪未切换歌曲。".into()), question, &actions);
        assert_eq!(spoken.text(), "洛雪未切换歌曲。");
        let error = display.unwrap_err();
        assert!(error.contains("听到「帮我搜一下 明天你好然后播放并收藏」"));
        assert!(error.contains(&actions));
        let feedback = format!("{}，已收藏。", "歌名".repeat(30));
        let (spoken, display) = music_feedback(Ok(feedback.clone()), question, &actions);
        assert_eq!(display.unwrap(), feedback);
        assert_eq!(spoken.text().chars().count(), 50);
    }
}
