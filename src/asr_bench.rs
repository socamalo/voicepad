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
use crate::config::SherpaConfig;
use crate::defaults::{FRAME_LEN, SAMPLE_RATE};
use crate::local_asr::LocalAsr;

/// 跑一遍，返回 (首字延迟 ms, 总耗时 ms, 每帧最坏耗时 ms, 识别文本)。
pub fn measure(cfg: &SherpaConfig, samples: &[f32]) -> Result<(u128, u128, u128, String)> {
    let mut asr = LocalAsr::new(cfg)?;

    let total_start = Instant::now();
    let mut first_char_ms: Option<u128> = None;
    let mut worst_frame_us: u128 = 0;

    for frame in samples.chunks(FRAME_LEN) {
        let frame_start = Instant::now();
        asr.accept(frame);
        let partial = asr.partial();
        let frame_us = frame_start.elapsed().as_micros();
        if frame_us > worst_frame_us {
            worst_frame_us = frame_us;
        }
        if first_char_ms.is_none() && !partial.trim().is_empty() {
            first_char_ms = Some(total_start.elapsed().as_millis());
        }
    }

    let text = asr.finish();
    let total_ms = total_start.elapsed().as_millis();
    Ok((
        first_char_ms.unwrap_or(u128::MAX),
        total_ms,
        worst_frame_us / 1000,
        text,
    ))
}

/// 命令行入口：`--bench-asr <wav>`
pub fn run(cfg: &SherpaConfig, path: &Path) -> Result<()> {
    let (samples, rate) = read_wav(path)?;
    let samples = if rate != SAMPLE_RATE {
        Resampler::new(rate, SAMPLE_RATE).process(&samples)
    } else {
        samples
    };
    let audio_s = samples.len() as f32 / SAMPLE_RATE as f32;

    println!(
        "模型 {}，音频 {:.2} 秒（{} 线程）",
        cfg.model, audio_s, cfg.num_threads
    );

    // 跑两遍：第一遍含模型加载与预热，第二遍才是稳态速度。
    let _ = measure(cfg, &samples);
    let (first_ms, total_ms, worst_ms, text) = measure(cfg, &samples)?;

    let first = if first_ms == u128::MAX {
        "（没出字）".to_owned()
    } else {
        format!("{first_ms} ms")
    };
    println!("首字延迟    {first}");
    println!("总耗时      {total_ms} ms");
    println!("实时率      {:.3}（越小越快，0.1 表示 10 秒音频 1 秒算完）", total_ms as f32 / 1000.0 / audio_s);
    println!("每帧最坏    {worst_ms} ms（每帧 10ms，超过就会积压）");
    println!("识别结果    {text}");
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
