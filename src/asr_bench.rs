//! 本机流式识别的延迟基准：量「首字延迟」和「每帧最坏耗时」。
//!
//! 语音输入最在意两件事：
//!   - 首字延迟：从开始说话到屏幕上出现第一个字要多久。
//!   - 每帧耗时：每 10ms 来一帧，识别必须在这一帧内算完，否则越积越多。
//! 两项都按真实喂帧的方式测（10ms 一帧，边喂边取整段假设）。

use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};

use crate::audio::resample::Resampler;
use crate::config::TinyAsrConfig;
use crate::defaults::{FRAME_LEN, SAMPLE_RATE};
use crate::local_asr::LocalAsr;

/// 跑一遍，返回 (首字延迟 ms, 总耗时 ms, 每帧耗时, 识别文本)。
pub fn measure(cfg: &TinyAsrConfig, samples: &[f32]) -> Result<Measure> {
    let mut asr = LocalAsr::new(cfg)?;

    let total_start = Instant::now();
    let mut first_char_ms: Option<u128> = None;
    let mut frame_us: Vec<u128> = Vec::new();
    let mut result_us: u128 = 0;

    for frame in samples.chunks(FRAME_LEN) {
        let frame_start = Instant::now();
        asr.accept(frame);
        let result_start = Instant::now();
        let partial = asr.partial();
        result_us += result_start.elapsed().as_micros();
        frame_us.push(frame_start.elapsed().as_micros());
        if first_char_ms.is_none() && !partial.trim().is_empty() {
            first_char_ms = Some(total_start.elapsed().as_millis());
        }
    }

    let text = asr.finish_audio();
    let total_ms = total_start.elapsed().as_millis();
    Ok(Measure {
        first_char_ms: first_char_ms.unwrap_or(u128::MAX),
        total_ms,
        frame_us,
        result_us,
        text,
    })
}

pub struct Measure {
    pub first_char_ms: u128,
    pub total_ms: u128,
    pub frame_us: Vec<u128>,
    /// 取整段假设（get_result）累计耗时。
    pub result_us: u128,
    pub text: String,
}

impl Measure {
    /// 百分位耗时（微秒）。
    fn pct_us(&self, p: f64) -> u128 {
        if self.frame_us.is_empty() {
            return 0;
        }
        let mut v = self.frame_us.clone();
        v.sort_unstable();
        let idx = ((v.len() - 1) as f64 * p).round() as usize;
        v[idx]
    }

    fn max_us(&self) -> u128 {
        self.frame_us.iter().copied().max().unwrap_or(0)
    }

    /// 每帧 10ms，超过这个值的帧会拖累实时性。
    fn over_budget_frames(&self) -> usize {
        self.frame_us.iter().filter(|us| **us > 10_000).count()
    }
}

/// 命令行入口：`--bench-asr <wav>`
pub fn run(cfg: &TinyAsrConfig, path: &Path) -> Result<()> {
    let (samples, rate) = read_wav(path)?;
    let samples = if rate != SAMPLE_RATE {
        Resampler::new(rate, SAMPLE_RATE).process(&samples)
    } else {
        samples
    };
    let audio_s = samples.len() as f32 / SAMPLE_RATE as f32;

    println!(
        "模型 {}（{}），音频 {:.2} 秒（{} 线程）",
        cfg.model_label, cfg.lang, audio_s, cfg.num_threads
    );

    // 跑两遍：第一遍含模型加载与预热，第二遍才是稳态速度。
    let _ = measure(cfg, &samples);
    let m = measure(cfg, &samples)?;

    let first = if m.first_char_ms == u128::MAX {
        "（没出字）".to_owned()
    } else {
        format!("{} ms", m.first_char_ms)
    };
    println!("首字延迟    {first}");
    println!(
        "总耗时      {} ms（实时率 {:.3}）",
        m.total_ms,
        m.total_ms as f32 / 1000.0 / audio_s
    );
    println!(
        "每帧耗时    p50 {:.2} ms / p95 {:.2} ms / 最大 {:.2} ms",
        m.pct_us(0.50) as f64 / 1000.0,
        m.pct_us(0.95) as f64 / 1000.0,
        m.max_us() as f64 / 1000.0
    );
    println!(
        "超预算帧    {} / {} 帧（每帧 10ms）",
        m.over_budget_frames(),
        m.frame_us.len()
    );
    println!(
        "取结果耗时  {} ms（占 {}%，每帧都要取一次整段假设）",
        m.result_us / 1000,
        (m.result_us as f64 / (m.total_ms as f64 * 1000.0) * 100.0).round()
    );
    println!("识别结果    {}", m.text);
    Ok(())
}

fn read_wav(path: &Path) -> Result<(Vec<f32>, u32)> {
    let mut reader = hound::WavReader::open(path)
        .with_context(|| format!("打不开 {}", path.display()))?;
    let spec = reader.spec();
    let channels = spec.channels.max(1) as usize;

    let mono: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => {
            let raw: Vec<f32> = reader.samples::<f32>().filter_map(|s| s.ok()).collect();
            downmix(&raw, channels)
        }
        hound::SampleFormat::Int => {
            let max = (1i64 << (spec.bits_per_sample - 1)) as f32;
            let raw: Vec<f32> = reader
                .samples::<i32>()
                .filter_map(|s| s.ok())
                .map(|v| v as f32 / max)
                .collect();
            downmix(&raw, channels)
        }
    };

    Ok((mono, spec.sample_rate))
}

fn downmix(data: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data.to_vec();
    }
    data.chunks(channels)
        .map(|c| c.iter().sum::<f32>() / channels as f32)
        .collect()
}
