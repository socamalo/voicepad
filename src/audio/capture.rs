//! 麦克风采集：cpal 回调只下混与转发，重采样、分段在独立线程里做。

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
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

struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn new(fs: f32, f0: f32, q: f32, highpass: bool) -> Self {
        let w0 = 2.0 * std::f32::consts::PI * f0 / fs;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let (b0, b1, b2) = if highpass {
            ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0)
        } else {
            ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0)
        };
        let a0 = 1.0 + alpha;
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }
    fn highpass(fs: f32, f0: f32) -> Self {
        Self::new(fs, f0, 0.707, true)
    }
    fn lowpass(fs: f32, f0: f32) -> Self {
        Self::new(fs, f0, 0.707, false)
    }
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// 采集诊断：打印默认输入设备的采样格式、各声道电平与底噪，帮助定位「收音差」。
pub fn probe(seconds: u32) -> Result<()> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| anyhow!("没有可用的麦克风"))?;
    let supported = device.default_input_config().context("获取麦克风配置失败")?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.config();
    let rate = config.sample_rate;
    let channels = config.channels as usize;
    println!("设备：{device}");
    println!("格式：{format:?}，{rate} Hz，{channels} 声道");
    println!("缓冲大小：{:?}", config.buffer_size);

    let captured: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let blocks: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = captured.clone();
    let block_sizes = blocks.clone();
    let err = |e: cpal::Error| eprintln!("流错误：{e}");

    let stream = match format {
        SampleFormat::F32 => device.build_input_stream(
            config.clone(),
            move |data: &[f32], _| {
                block_sizes.lock().unwrap().push(data.len() / channels);
                sink.lock().unwrap().extend_from_slice(data);
            },
            err,
            None,
        )?,
        SampleFormat::I16 => device.build_input_stream(
            config.clone(),
            move |data: &[i16], _| {
                block_sizes.lock().unwrap().push(data.len() / channels);
                sink.lock()
                    .unwrap()
                    .extend(data.iter().map(|&v| v as f32 / 32768.0));
            },
            err,
            None,
        )?,
        SampleFormat::U16 => device.build_input_stream(
            config.clone(),
            move |data: &[u16], _| {
                block_sizes.lock().unwrap().push(data.len() / channels);
                sink.lock()
                    .unwrap()
                    .extend(data.iter().map(|&v| (v as f32 - 32768.0) / 32768.0));
            },
            err,
            None,
        )?,
        other => bail!("麦克风采样格式暂不支持：{other:?}"),
    };
    stream.play().context("启动麦克风失败")?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(seconds as u64) {
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(stream);

    let data = captured.lock().unwrap().clone();
    let frames = data.len() / channels;
    println!("采到 {} 帧（{:.2} 秒）", frames, frames as f32 / rate as f32);
    let sizes = blocks.lock().unwrap().clone();
    if let (Some(min), Some(max)) = (sizes.iter().min(), sizes.iter().max()) {
        let mut sorted = sizes.clone();
        sorted.sort_unstable();
        println!(
            "回调 {} 次，每块 {}–{} 帧（中位 {}）",
            sizes.len(),
            min,
            max,
            sorted[sorted.len() / 2]
        );
    }

    let mono_all: Vec<f32> = data
        .chunks(channels.max(1))
        .map(|c| c.iter().sum::<f32>() / c.len() as f32)
        .collect();
    let wav_path = std::env::current_dir()
        .unwrap_or_default()
        .join("audio-probe.wav");
    if let Err(e) = std::fs::write(&wav_path, super::wav::encode_pcm16(&mono_all, rate)) {
        eprintln!("写 {} 失败：{e}", wav_path.display());
    } else {
        println!("已保存录音：{}", wav_path.display());
    }

    let db = |x: f32| {
        if x <= 1e-7 {
            -140.0
        } else {
            20.0 * x.log10()
        }
    };
    let mut ch_rms = vec![0.0f64; channels];
    let mut ch_peak = vec![0.0f32; channels];
    for (i, &v) in data.iter().enumerate() {
        let c = i % channels;
        ch_rms[c] += (v as f64) * (v as f64);
        ch_peak[c] = ch_peak[c].max(v.abs());
    }
    for c in 0..channels {
        let rms = (ch_rms[c] / frames.max(1) as f64).sqrt() as f32;
        println!(
            "声道 {c}：RMS {:.1} dBFS，峰值 {:.1} dBFS",
            db(rms),
            db(ch_peak[c])
        );
    }
    if channels >= 2 && frames > 0 {
        let (mut num, mut d0, mut d1) = (0.0f64, 0.0f64, 0.0f64);
        for f in 0..frames {
            let a = data[f * channels] as f64;
            let b = data[f * channels + 1] as f64;
            num += a * b;
            d0 += a * a;
            d1 += b * b;
        }
        let corr = if d0 > 0.0 && d1 > 0.0 {
            num / (d0 * d1).sqrt()
        } else {
            0.0
        };
        println!("声道 0/1 相关系数：{corr:.3}（接近 -1 表示反相，混音会互相抵消）");
    }

    // 10ms 帧的电平分布，比较「平均混音」和「能量最大声道」。
    let frame_len = (rate as usize / 100).max(1);
    let mut mono_dbs = Vec::new();
    for f in 0..(frames / frame_len) {
        let mut sum = 0.0f64;
        for i in 0..frame_len {
            let base = (f * frame_len + i) * channels;
            let mut acc = 0.0f32;
            for c in 0..channels {
                acc += data[base + c];
            }
            acc /= channels as f32;
            sum += (acc as f64) * (acc as f64);
        }
        mono_dbs.push(db((sum / frame_len as f64).sqrt() as f32));
    }
    if !mono_dbs.is_empty() {
        let mut sorted = mono_dbs.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let pick = |q: f32| sorted[((sorted.len() - 1) as f32 * q) as usize];
        println!(
            "10ms 帧电平（平均混音）dBFS：p10 {:.1}，p50 {:.1}，p90 {:.1}，p99 {:.1}，最大 {:.1}",
            pick(0.10),
            pick(0.50),
            pick(0.90),
            pick(0.99),
            *sorted.last().unwrap()
        );

        // 语音带（200–3800 Hz）滤波后再看一次：滤掉低频隆隆声和高频噪声。
        let mut hp = Biquad::highpass(rate as f32, 200.0);
        let mut lp = Biquad::lowpass(rate as f32, 3800.0);
        let mut band_frames = Vec::new();
        for f in 0..(frames / frame_len) {
            let mut sum = 0.0f64;
            for i in 0..frame_len {
                let base = (f * frame_len + i) * channels;
                let mut acc = 0.0f32;
                for c in 0..channels {
                    acc += data[base + c];
                }
                let v = lp.process(hp.process(acc / channels as f32));
                sum += (v as f64) * (v as f64);
            }
            band_frames.push(db((sum / frame_len as f64).sqrt() as f32));
        }
        let mut bs = band_frames.clone();
        bs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let bpick = |q: f32| bs[((bs.len() - 1) as f32 * q) as usize];
        println!(
            "10ms 帧电平（200–3800 Hz 带通后）dBFS：p10 {:.1}，p50 {:.1}，p90 {:.1}，p99 {:.1}，最大 {:.1}",
            bpick(0.10),
            bpick(0.50),
            bpick(0.90),
            bpick(0.99),
            *bs.last().unwrap()
        );

        // 模拟当前 VAD 和不同灵敏度下的误触发次数（原始 / 带通）。
        let lin = |d: f32| 10f64.powf(d as f64 / 10.0);
        let mut env = lin(mono_dbs[0]);
        let mut smooth_dbs = Vec::with_capacity(mono_dbs.len());
        for &d in &mono_dbs {
            env = env * 0.70 + lin(d) * 0.30; // ~30ms 平滑
            smooth_dbs.push(10.0 * (env.max(1e-14)).log10() as f32);
        }
        let mut env_b = lin(band_frames[0]);
        let mut smooth_band = Vec::with_capacity(band_frames.len());
        for &d in &band_frames {
            env_b = env_b * 0.70 + lin(d) * 0.30;
            smooth_band.push(10.0 * (env_b.max(1e-14)).log10() as f32);
        }
        let mut s = smooth_dbs.clone();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let spick = |q: f32| s[((s.len() - 1) as f32 * q) as usize];
        println!(
            "30ms 平滑后 dBFS：p10 {:.1}，p50 {:.1}，p90 {:.1}，p99 {:.1}，最大 {:.1}",
            spick(0.10),
            spick(0.50),
            spick(0.90),
            spick(0.99),
            *s.last().unwrap()
        );

        for (tag, levels) in [("原始", &smooth_dbs), ("带通", &smooth_band)] {
            for (margin, hold_ms) in
                [(9.0f32, 250u32), (6.0, 200), (5.0, 200), (4.0, 200), (3.0, 180)]
            {
                let mut noise_db = -60.0f32;
                let mut run = 0u32;
                let mut starts = 0u32;
                let need = hold_ms / 10;
                for d in levels {
                    let speech = *d > (noise_db + margin).max(-58.0);
                    if !speech {
                        noise_db = (noise_db * 0.95 + *d * 0.05).clamp(-90.0, -30.0);
                    }
                    if speech {
                        run += 1;
                        if run == need {
                            starts += 1;
                        }
                    } else {
                        run = 0;
                    }
                }
                println!(
                    "模拟 VAD【{tag}】（margin {margin:.1} dB，持续 {hold_ms} ms）：{seconds} 秒内起段 {starts} 次（末端噪声底 {noise_db:.1} dBFS）"
                );
            }
        }

        // 用当前实际的 Segmenter 跑一遍，看这段环境声会误起多少段。
        let mut rs = Resampler::new(rate, SAMPLE_RATE);
        let mono16 = rs.process(&mono_all);
        let mut seg = Segmenter::new(1.2);
        let mut evs = Vec::new();
        let mut starts = 0usize;
        for frame in mono16.chunks(FRAME_LEN) {
            if frame.len() < FRAME_LEN {
                break;
            }
            evs.clear();
            seg.push_frame(frame, &mut evs);
            starts += evs
                .iter()
                .filter(|e| matches!(e, super::vad::AudioEvent::Started { .. }))
                .count();
        }
        println!("新 VAD 跑这段环境声：{seconds} 秒内起段 {starts} 次");
    }
    Ok(())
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
    local: Option<crate::config::TinyAsrConfig>,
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
    crate::logging::info(format!(
        "采集格式：{sample_format:?}，{in_rate} Hz，{channels} 声道"
    ));

    // 256 块 × 10ms = 2.5 秒余量；识别线程偶尔卡一下也不丢声音。
    let (raw_tx, raw_rx) = bounded::<Vec<f32>>(256);
    let dropped = Arc::new(AtomicU64::new(0));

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
            let d = dropped.clone();
            device.build_input_stream(
                config.clone(),
                move |data: &[f32], _| {
                    if tx.try_send(downmix_f32(data, channels)).is_err() {
                        d.fetch_add(1, Ordering::Relaxed);
                    }
                },
                on_err,
                None,
            )?
        }
        SampleFormat::I16 => {
            let tx = raw_tx.clone();
            let d = dropped.clone();
            device.build_input_stream(
                config.clone(),
                move |data: &[i16], _| {
                    let mono: Vec<f32> = data
                        .chunks(channels)
                        .map(|c| c.iter().map(|&v| v as f32 / 32768.0).sum::<f32>() / channels as f32)
                        .collect();
                    if tx.try_send(mono).is_err() {
                        d.fetch_add(1, Ordering::Relaxed);
                    }
                },
                on_err,
                None,
            )?
        }
        SampleFormat::U16 => {
            let tx = raw_tx.clone();
            let d = dropped.clone();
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
                    if tx.try_send(mono).is_err() {
                        d.fetch_add(1, Ordering::Relaxed);
                    }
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
    let worker = thread::spawn(move || {
        worker_loop(raw_rx, in_rate, silence_ms, worker_sink, local, dropped)
    });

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
    local_cfg: Option<crate::config::TinyAsrConfig>,
    dropped: Arc<AtomicU64>,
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
    let mut blocks_seen: u32 = 0;
    let mut reported_drops: u64 = 0;

    while let Ok(block) = rx.recv() {
        blocks_seen += 1;
        if blocks_seen % 100 == 0 {
            let total = dropped.load(Ordering::Relaxed);
            if total > reported_drops {
                crate::logging::warn(format!(
                    "音频采集丢块：累计 {total} 块（每块约 10ms）"
                ));
                reported_drops = total;
            }
        }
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

