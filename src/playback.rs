//! Play mono 24 kHz PCM from memory. Cancelling the job drops the output stream.
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use dictapet_rust::chat::SAMPLE_RATE;
use std::time::Duration;
use tokio::sync::oneshot;

const DEVICE: &str = "无法播放语音，请检查默认输出设备。";

struct Audio {
    pcm: Vec<i16>,
    rate: u64,
    position: u64,
}
impl Audio {
    fn fill<T: SizedSample + FromSample<f32>>(&mut self, out: &mut [T], channels: usize) -> bool {
        // Advance in source samples with a rational step, duplicating mono across channels.
        for frame in out.chunks_mut(channels) {
            let index = (self.position / self.rate) as usize;
            let sample = if let Some(&left) = self.pcm.get(index) {
                let right = self.pcm.get(index + 1).copied().unwrap_or(left);
                let weight = (self.position % self.rate) as f32 / self.rate as f32;
                self.position += u64::from(SAMPLE_RATE);
                (left as f32 + (right as f32 - left as f32) * weight) / 32768.
            } else {
                0.
            };
            frame.fill(T::from_sample(sample));
        }
        self.position / self.rate >= self.pcm.len() as u64
    }
}

async fn output<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    cfg: &cpal::StreamConfig,
    pcm: Vec<i16>,
) -> Result<(), &'static str> {
    let rate = cfg.sample_rate.0;
    let channels = cfg.channels as usize;
    if rate == 0 || channels == 0 {
        return Err(DEVICE);
    }
    let duration = Duration::from_secs_f64(pcm.len() as f64 / SAMPLE_RATE as f64);
    let mut audio = Audio {
        pcm,
        rate: rate.into(),
        position: 0,
    };
    let (done, finished) = oneshot::channel();
    let mut done = Some(done);
    let (failed, error) = oneshot::channel();
    let mut failed = Some(failed);
    let stream = device
        .build_output_stream(
            cfg,
            move |out: &mut [T], info| {
                if audio.fill(out, channels)
                    && let Some(done) = done.take()
                {
                    let ts = info.timestamp();
                    let latency = ts.playback.duration_since(&ts.callback).unwrap_or_default();
                    let buffer =
                        Duration::from_secs_f64((out.len() / channels) as f64 / rate as f64);
                    let _ = done.send(latency + buffer);
                }
            },
            move |_| {
                if let Some(failed) = failed.take() {
                    let _ = failed.send(());
                }
            },
            None,
        )
        .map_err(|_| DEVICE)?;
    stream.play().map_err(|_| DEVICE)?;
    tokio::select! {
        _ = error => Err(DEVICE),
        _ = tokio::time::sleep(duration + Duration::from_secs(5)) => Err(DEVICE),
        result = async {
            let delay = finished.await.map_err(|_| DEVICE)?;
            tokio::time::sleep(delay).await;
            Ok(())
        } => result,
    }
}

pub async fn play(pcm: Vec<i16>) -> Result<(), &'static str> {
    let device = cpal::default_host().default_output_device().ok_or(DEVICE)?;
    let cfg = device.default_output_config().map_err(|_| DEVICE)?;
    macro_rules! play {
        ($t:ty) => {
            output::<$t>(&device, &cfg.config(), pcm).await
        };
    }
    match cfg.sample_format() {
        SampleFormat::F32 => play!(f32),
        SampleFormat::F64 => play!(f64),
        SampleFormat::I16 => play!(i16),
        SampleFormat::I24 => play!(cpal::I24),
        SampleFormat::I32 => play!(i32),
        SampleFormat::U16 => play!(u16),
        _ => Err(DEVICE),
    }
}

#[test]
fn mono_to_stereo_interpolates_and_stops_at_silence() {
    let mut audio = Audio {
        pcm: vec![0, 16384, -16384],
        rate: 48000,
        position: 0,
    };
    let mut out = [1f32; 8];
    assert!(!audio.fill(&mut out, 2));
    assert_eq!(out, [0., 0., 0.25, 0.25, 0.5, 0.5, 0., 0.]);
    assert!(audio.fill(&mut out, 2));
    assert_eq!(out, [-0.5, -0.5, -0.5, -0.5, 0., 0., 0., 0.]);
}
