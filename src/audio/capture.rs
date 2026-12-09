//! 麦克风采集：cpal 回调只下混与转发，重采样、分段在独立线程里做。

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::{self, JoinHandle};

use anyhow::{Context, Result, anyhow, bail};
use cpal::SampleFormat;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossbeam_channel::{Receiver, Sender, bounded};

use super::resample::Resampler;
use super::vad::{AudioEvent, Segmenter};
use crate::defaults::{FRAME_LEN, SAMPLE_RATE};
use crate::local_asr::LocalAsr;
use crate::pipeline::{AsrJob, UiEvent};

pub fn list_devices() -> Vec<String> {
    let host = cpal::default_host();
    let mut names: Vec<String> = host
        .input_devices()
        .map(|it| it.map(|d| d.to_string()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

pub fn default_device_name() -> Option<String> {
    cpal::default_host()
        .default_input_device()
        .map(|d| d.to_string())
}

#[derive(Clone)]
pub struct Sink {
    pub asr_tx: tokio::sync::mpsc::UnboundedSender<AsrJob>,
    pub ui_tx: Sender<UiEvent>,
    pub ctx: egui::Context,
}

impl Sink {
    fn notify(&self) {
        self.ctx.request_repaint();
    }

    fn error(&self, msg: String) {
        let _ = self.ui_tx.send(UiEvent::Error { msg });
        self.notify();
    }
}

pub struct AudioSession {
    // 持有 stream 才能持续采集；丢弃即停止。
    stream: Option<cpal::Stream>,
    worker: Option<JoinHandle<()>>,
}

impl AudioSession {
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stream = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for AudioSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn start(
    device_name: Option<&str>,
    silence_ms: Arc<AtomicU32>,
    sink: Sink,
    local: Option<crate::config::SherpaConfig>,
) -> Result<AudioSession> {
    let host = cpal::default_host();
    let device = match device_name {
        Some(name) => host
            .input_devices()
            .context("枚举麦克风失败")?
            .find(|d| d.to_string() == name)
            .ok_or_else(|| anyhow!("找不到麦克风：{name}"))?,
        None => host
            .default_input_device()
            .ok_or_else(|| anyhow!("没有可用的麦克风"))?,
    };

    let supported = device.default_input_config().context("读取麦克风参数失败")?;
    let sample_format = supported.sample_format();
    let config: cpal::StreamConfig = supported.config();
    let in_rate = config.sample_rate;
    let channels = config.channels as usize;

    let (raw_tx, raw_rx) = bounded::<Vec<f32>>(64);

    let err_sink = sink.clone();
    let on_err = move |e: cpal::Error| match e.kind() {
        // 缓冲抖动和路由变化都是瞬时的，流还在跑，不打扰用户。
        cpal::ErrorKind::Xrun => {
            eprintln!("麦克风缓冲抖动：{e}");
        }
        cpal::ErrorKind::DeviceChanged => {
            eprintln!("音频路由变化：{e}");
        }
        _ => err_sink.error(format!("麦克风出错：{e}")),
    };

    let stream = match sample_format {
        SampleFormat::F32 => {
            let tx = raw_tx.clone();
            device.build_input_stream(
                config.clone(),
                move |data: &[f32], _| {
                    let _ = tx.try_send(downmix_f32(data, channels));
                },
                on_err,
                None,
            )?
        }
        SampleFormat::I16 => {
            let tx = raw_tx.clone();
            device.build_input_stream(
                config.clone(),
                move |data: &[i16], _| {
                    let mono: Vec<f32> = data
                        .chunks(channels)
                        .map(|c| c.iter().map(|&v| v as f32 / 32768.0).sum::<f32>() / channels as f32)
                        .collect();
                    let _ = tx.try_send(mono);
                },
                on_err,
                None,
            )?
        }
        SampleFormat::U16 => {
            let tx = raw_tx.clone();
            device.build_input_stream(
                config.clone(),
                move |data: &[u16], _| {
                    let mono: Vec<f32> = data
                        .chunks(channels)
                        .map(|c| {
                            c.iter()
                                .map(|&v| (v as f32 - 32768.0) / 32768.0)
                                .sum::<f32>()
                                / channels as f32
                        })
                        .collect();
                    let _ = tx.try_send(mono);
                },
                on_err,
                None,
            )?
        }
        other => bail!("麦克风采样格式暂不支持：{other:?}"),
    };

    stream.play().context("启动麦克风失败")?;
    drop(raw_tx);

    let worker_sink = sink.clone();
    let worker =
        thread::spawn(move || worker_loop(raw_rx, in_rate, silence_ms, worker_sink, local));

    Ok(AudioSession {
        stream: Some(stream),
        worker: Some(worker),
    })
}

fn downmix_f32(data: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data.to_vec();
    }
    data.chunks(channels)
        .map(|c| c.iter().sum::<f32>() / channels as f32)
        .collect()
}

fn worker_loop(
    rx: Receiver<Vec<f32>>,
    in_rate: u32,
    silence_ms: Arc<AtomicU32>,
    sink: Sink,
    local_cfg: Option<crate::config::SherpaConfig>,
) {
    let mut resampler = Resampler::new(in_rate, SAMPLE_RATE);
    let mut segmenter = Segmenter::new(silence_ms.load(Ordering::Relaxed) as f32 / 1000.0);
    let mut local = match local_cfg {
        Some(cfg) => match LocalAsr::new(&cfg) {
            Ok(asr) => Some(asr),
            Err(e) => {
                sink.error(format!("本地识别启动失败：{e:#}"));
                None
            }
        },
        None => None,
    };
    let mut current_seg: Option<u64> = None;
    let mut last_partial = String::new();
    let mut idle_frames: u32 = 0;
    let mut last_ms = u32::MAX;
    let mut acc: Vec<f32> = Vec::with_capacity(FRAME_LEN * 8);
    let mut events: Vec<AudioEvent> = Vec::new();

    while let Ok(block) = rx.recv() {
        let want = silence_ms.load(Ordering::Relaxed);
        if want != last_ms {
            segmenter.set_silence_commit(want as f32 / 1000.0);
            last_ms = want;
        }

        let converted = resampler.process(&block);
        acc.extend_from_slice(&converted);
        while acc.len() >= FRAME_LEN {
            let frame: Vec<f32> = acc.drain(..FRAME_LEN).collect();
            events.clear();
            segmenter.push_frame(&frame, &mut events);

            if let Some(asr) = local.as_mut() {
                // 每一帧都喂给识别器：段起点之前的半秒预录里就有开头的字，
                // 只在开段后才喂会把第一个字切掉。
                asr.accept(&frame);

                for ev in events.drain(..) {
                    match ev {
                        AudioEvent::Started { seg } => {
                            current_seg = Some(seg);
                            last_partial.clear();
                            let _ = sink.ui_tx.send(UiEvent::Started { seg });
                        }
                        AudioEvent::Chunk { .. } => {}
                        AudioEvent::SegmentEnd { seg, .. } => {
                            let raw = asr.finish();
                            let _ = sink.ui_tx.send(UiEvent::SegmentFinal { seg, raw });
                            current_seg = None;
                            last_partial.clear();
                        }
                    }
                }

                if let Some(seg) = current_seg {
                    idle_frames = 0;
                    let partial = asr.partial();
                    if partial != last_partial {
                        last_partial = partial.clone();
                        if !partial.is_empty() {
                            let _ = sink.ui_tx.send(UiEvent::AsrReplace { seg, text: partial });
                        }
                        sink.notify();
                    }
                } else {
                    // 长时间没说话：把流清掉，别让静音一直堆着占 CPU。
                    idle_frames += 1;
                    if idle_frames >= 500 {
                        asr.reset();
                        idle_frames = 0;
                    }
                }
            } else {
                dispatch(&mut events, &sink);
            }
        }
    }

    events.clear();
    segmenter.flush(&mut events);
    if let Some(asr) = local.as_mut() {
        for ev in events.drain(..) {
            match ev {
                AudioEvent::Started { seg } => {
                    let _ = sink.ui_tx.send(UiEvent::Started { seg });
                }
                AudioEvent::Chunk { .. } => {}
                AudioEvent::SegmentEnd { seg, .. } => {
                    let raw = asr.finish();
                    let _ = sink.ui_tx.send(UiEvent::SegmentFinal { seg, raw });
                }
            }
        }
        asr.reset();
        sink.notify();
    } else {
        dispatch(&mut events, &sink);
    }
}

fn dispatch(events: &mut Vec<AudioEvent>, sink: &Sink) {
    let mut touched = false;
    for ev in events.drain(..) {
        touched = true;
        match ev {
            AudioEvent::Started { seg } => {
                let _ = sink.ui_tx.send(UiEvent::Started { seg });
            }
            AudioEvent::Chunk { seg, samples } => {
                let _ = sink.asr_tx.send(AsrJob::Chunk { seg, samples });
            }
            AudioEvent::SegmentEnd { seg, samples } => {
                let _ = sink.asr_tx.send(AsrJob::SegmentEnd { seg, samples });
            }
        }
    }
    if touched {
        sink.notify();
    }
}

