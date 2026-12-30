//! The audio driver runs in a short-lived process. Only the parent can upload.
use crate::{playback, store};
use cpal::{
    SampleFormat as F,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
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
    sync::oneshot,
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
    if let Err(e) = capture(simulated) {
        let _ = signal(e);
    }
}
pub enum Event {
    Ready,
    Processing,
    Thinking,
    Answer(String),
    Speaking,
    Authenticated(bool),
    Done(Result<String, String>),
}
pub struct Job {
    pub events: mpsc::Receiver<Event>,
    stop: Option<oneshot::Sender<()>>,
    cancel: Option<oneshot::Sender<()>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        if let Some(tx) = self.cancel.take() {
            let _ = tx.send(());
        }
    }
}
impl Job {
    pub fn stop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
    pub fn start(demo: bool, chat: Option<store::ChatPrefs>) -> std::io::Result<Self> {
        let (tx, events) = mpsc::channel();
        let (stop, rx) = oneshot::channel();
        let (cancel, abort) = oneshot::channel();
        // Every job has a private receiver. Dropping it also prevents late delivery to a new recording.
        std::thread::Builder::new()
            .name("dictapet-session".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async {
                    tokio::select! {biased;
                    _=abort=>{},
                    result=run(demo,&tx,rx,chat)=>{let _=tx.send(Event::Done(result));}
                    }
                });
                rt.shutdown_timeout(Duration::from_secs(1));
            })?;
        Ok(Job {
            events,
            stop: Some(stop),
            cancel: Some(cancel),
        })
    }
}
async fn run(
    demo: bool,
    tx: &mpsc::Sender<Event>,
    rx: oneshot::Receiver<()>,
    prefs: Option<store::ChatPrefs>,
) -> Result<String, String> {
    let mut child = tokio::process::Command::new(std::env::current_exe().map_err(|_| STOPPED)?)
        .arg(if demo {
            "--simulate-capture"
        } else {
            "--capture"
        })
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
        .write_u8(if prefs.is_some() { b'J' } else { b'R' })
        .await
        .map_err(|_| STOPPED)?;
    if !matches!(
        timeout(Duration::from_secs(10), output.read_u8()).await,
        Ok(Ok(b'R'))
    ) {
        return Err(DEVICE.into());
    }
    tx.send(Event::Ready).map_err(|_| STOPPED)?;
    let status = tokio::select! {
    _=rx=>{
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
        b"T" if prefs.is_some() => return Err("录音太短，请重新提问。".into()),
        b"T" => return Err(SHORT.into()),
        b"Q" => return Err(QUIET.into()),
        _ => {}
    }
    if wav.len() > MAX || wav.len() < 8044 || &wav[..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return Err(STOPPED.into());
    }
    if demo {
        tokio::time::sleep(Duration::from_millis(550)).await;
        if prefs.is_some() {
            tx.send(Event::Thinking).map_err(|_| STOPPED)?;
            tokio::time::sleep(Duration::from_millis(400)).await;
            let reply = String::from("你好！本次离线演示结束后，麦克风会保持关闭。");
            tx.send(Event::Answer(reply.clone())).map_err(|_| STOPPED)?;
            tx.send(Event::Speaking).map_err(|_| STOPPED)?;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            return Ok(reply);
        }
        return Ok("这是一条离线演示文本。你可以在这里编辑文字，按 Esc 关闭气泡。".into());
    }
    let (_, key) = store::resolve().map_err(|_| "无法读取本机凭据，请检查凭据管理器。")?;
    tokio::task::yield_now().await;
    let response = transcribe(&key, wav).await;
    if response.is_ok() || matches!(response, Err(Error::Unauthorized)) {
        let _ = tx.send(Event::Authenticated(response.is_ok()));
    }
    let question = response.map_err(|e| e.user_message().to_owned())?;
    let Some(prefs) = prefs else {
        return Ok(question);
    };
    tx.send(Event::Thinking).map_err(|_| STOPPED)?;
    let on_error = |e: Error| {
        if e == Error::Unauthorized {
            let _ = tx.send(Event::Authenticated(false));
        }
        e.user_message().to_owned()
    };
    tokio::task::yield_now().await;
    let reply = chat::answer(&key, &question, &store::chat_prompt(), &prefs.style)
        .await
        .map_err(on_error)?;
    tx.send(Event::Answer(reply.text().to_owned()))
        .map_err(|_| STOPPED)?;
    tokio::task::yield_now().await;
    let pcm = chat::synthesize(&key, &reply, prefs.voice)
        .await
        .map_err(on_error)?;
    tx.send(Event::Speaking).map_err(|_| STOPPED)?;
    tokio::task::yield_now().await;
    playback::play(pcm).await?;
    Ok(reply.text().to_owned())
}
