//! 命令行冒烟：把一段 WAV 走完整的「分段 → 识别 → 修订」链路，验证真实接口。

use std::path::Path;

use anyhow::{Context, Result};

use crate::asr::AsrClient;
use crate::audio::resample::Resampler;
use crate::audio::vad::{AudioEvent, Segmenter};
use crate::audio::wav;
use crate::config::Resolved;
use crate::defaults::*;
use crate::editor::Document;
use crate::llm::LlmClient;
use crate::local_asr::LocalAsr;

/// 只测修订：给一段文字，跑一遍真实请求并打印耗时。用来判断慢在提示词还是生成。
pub async fn probe_llm(cfg: Resolved, text: &str) -> Result<()> {
    use crate::llm::LlmClient;
    let client = LlmClient::new(
        &cfg.llm,
        &cfg.system_prompt_extra,
        cfg.reasoning_effort.clone(),
        cfg.thinking.clone(),
        cfg.compact,
    );
    println!("接口 {}  模型 {}", cfg.llm.url, cfg.llm.model);
    println!("输入 {} 字：{}", text.chars().count(), text);
    println!("预热：{:?} ms", client.warmup().await);

    for i in 1..=3 {
        let started = std::time::Instant::now();
        let mut first: Option<u128> = None;
        let res = client
            .revise("", "", text, |_p| {
                if first.is_none() {
                    first = Some(started.elapsed().as_millis());
                }
            })
            .await;
        match res {
            Ok(out) => println!(
                "第 {i} 次：首字 {:?} ms，总 {} ms，{} 字，截断={}：{}",
                first,
                started.elapsed().as_millis(),
                out.cur.chars().count(),
                out.truncated,
                out.cur
            ),
            Err(e) => println!("第 {i} 次失败：{e:#}"),
        }
    }
    Ok(())
}

pub async fn transcribe_file(cfg: Resolved, path: &Path) -> Result<()> {    let (samples, rate) = read_wav(path)?;
    let samples = if rate != SAMPLE_RATE {
        Resampler::new(rate, SAMPLE_RATE).process(&samples)
    } else {
        samples
    };
    println!(
        "读取 {} 秒音频，开始分段识别…",
        samples.len() as f32 / SAMPLE_RATE as f32
    );

    let mut segmenter = Segmenter::new(SILENCE_DEFAULT_S);
    let mut events = Vec::new();
    for frame in samples.chunks(FRAME_LEN) {
        segmenter.push_frame(frame, &mut events);
    }
    segmenter.flush(&mut events);

    let asr = AsrClient::new(&cfg.asr);
    let llm = LlmClient::new(
        &cfg.llm,
        &cfg.system_prompt_extra,
        cfg.reasoning_effort.clone(),
        cfg.thinking.clone(),
        cfg.compact,
    );
    let mut texts: std::collections::HashMap<u64, String> = Default::default();
    let mut doc = Document::new();

    for ev in events {
        match ev {
            AudioEvent::Started { seg } => println!("\n── 第 {seg} 段 ──"),
            AudioEvent::Chunk { seg, samples } => {
                let wav = wav::encode_pcm16(&samples, SAMPLE_RATE);
                let t0 = std::time::Instant::now();
                let mut first = true;
                let res = asr
                    .transcribe(wav, |delta| {
                        if first {
                            first = false;
                            print!("[首字 {}ms] ", t0.elapsed().as_millis());
                        }
                        print!("{delta}");
                        use std::io::Write;
                        let _ = std::io::stdout().flush();
                    })
                    .await;
                match res {
                    Ok(text) => {
                        texts.entry(seg).or_default().push_str(&text);
                    }
                    Err(e) => println!("\n识别失败：{e:#}"),
                }
            }
            AudioEvent::SegmentEnd { seg, samples: _ } => {
                let raw = texts.remove(&seg).unwrap_or_default();
                println!("\n原文：{raw}");
                if raw.trim().is_empty() {
                    continue;
                }

                let prev = doc.prev_paragraph();
                let prev_for_request = if prev.chars().count() > PREV_MAX_CHARS {
                    String::new()
                } else {
                    prev
                };
                let head: Vec<char> = doc.head_text().chars().collect();
                let cut = head
                    .len()
                    .saturating_sub(prev_for_request.chars().count());
                let from = cut.saturating_sub(CONTEXT_CHARS);
                let context: String = head[from..cut.min(head.len())].iter().collect();

                let t0 = std::time::Instant::now();
                let mut first = true;
                let res = llm
                    .revise(&context, &prev_for_request, &raw, |cur| {
                        if first {
                            first = false;
                            print!("\n修订首字 {}ms：", t0.elapsed().as_millis());
                        }
                        print!("\r修订：{cur}");
                        use std::io::Write;
                        let _ = std::io::stdout().flush();
                    })
                    .await;

                match res {
                    Ok(outcome) => {
                        if let Some(new_prev) = &outcome.prev_change {
                            let _ = doc.replace_prev_paragraph(&prev_for_request, new_prev);
                            println!("\n（上一段改为：{new_prev}）");
                        }
                        if !outcome.cur.trim().is_empty() {
                            if !doc.text.is_empty() && !doc.text.ends_with('\n') {
                                doc.text.push('\n');
                            }
                            doc.text.push_str(&outcome.cur);
                        }
                        println!("\n修订：{}", outcome.cur);
                        if outcome.truncated {
                            println!("（输出异常，已保留原文）");
                        }
                    }
                    Err(e) => {
                        if !doc.text.is_empty() && !doc.text.ends_with('\n') {
                            doc.text.push('\n');
                        }
                        doc.text.push_str(&raw);
                        println!("\n修订失败：{e:#}，保留原文");
                    }
                }
            }
        }
    }

    println!("\n\n──── 全文 ────\n{}", doc.text);
    Ok(())
}

pub async fn transcribe_file_local(cfg: Resolved, path: &Path) -> Result<()> {
    let tiny = cfg
        .tinyasr
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("配置里缺少 [tinyasr] 段"))?;
    let (samples, rate) = read_wav(path)?;
    let samples = if rate != SAMPLE_RATE {
        Resampler::new(rate, SAMPLE_RATE).process(&samples)
    } else {
        samples
    };

    let mut asr = LocalAsr::new(tiny)?;
    println!(
        "本机识别 {} 秒音频（{} / {}）…",
        samples.len() as f32 / SAMPLE_RATE as f32,
        tiny.model_label,
        tiny.lang
    );

    let t0 = std::time::Instant::now();
    let mut last = String::new();
    for frame in samples.chunks(FRAME_LEN) {
        asr.accept(frame);
        let partial = asr.partial();
        if partial != last {
            last = partial.clone();
            print!("\r{partial}");
            use std::io::Write;
            let _ = std::io::stdout().flush();
        }
    }
    let text = asr.finish_audio();
    println!("\n识别完成（{}ms）：{text}", t0.elapsed().as_millis());
    if text.trim().is_empty() {
        return Ok(());
    }

    let llm = LlmClient::new(
        &cfg.llm,
        &cfg.system_prompt_extra,
        cfg.reasoning_effort.clone(),
        cfg.thinking.clone(),
        cfg.compact,
    );
    let out = llm
        .revise("", "", &text, |cur| {
            print!("\r修订：{cur}");
            use std::io::Write;
            let _ = std::io::stdout().flush();
        })
        .await?;
    println!("\n修订：{}", out.cur);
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
