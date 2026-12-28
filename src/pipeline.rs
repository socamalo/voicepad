//! 后台管线：识别任务与修订任务各一条，按队列串行。

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use crossbeam_channel::Sender;

use crate::asr::AsrClient;
use crate::audio::wav;
use crate::config::ResolvedEndpoint;
use crate::defaults;
use crate::llm::LlmClient;

pub enum AsrJob {
    Chunk { seg: u64, samples: Vec<f32> },
    SegmentEnd { seg: u64, samples: Vec<f32> },
}

pub struct LlmJob {
    pub seg: u64,
    pub raw: String,
    pub context: String,
    pub prev: String,
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    Started { seg: u64 },
    AsrAppend { seg: u64, text: String },
    /// 本地流式识别：用整段最新假设替换这一段。
    AsrReplace { seg: u64, text: String },
    SegmentFinal { seg: u64, raw: String },
    RevisionTarget { seg: u64, target: String },
    RevisionDone {
        seg: u64,
        prev_new: String,
        prev_snapshot: String,
        cur: String,
        truncated: bool,
    },
    FirstTokenAsr { ms: u64 },
    FirstTokenLlm { ms: u64 },
    Error { msg: String },
}

pub fn spawn_asr(
    handle: &tokio::runtime::Handle,
    cfg: ResolvedEndpoint,
    ui_tx: Sender<UiEvent>,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<AsrJob>,
    ctx: egui::Context,
) {
    handle.spawn(async move {
        let client = AsrClient::new(&cfg);
        let mut texts: HashMap<u64, String> = HashMap::new();
        let mut deferred: VecDeque<AsrJob> = VecDeque::new();

        loop {
            let job = match deferred.pop_front() {
                Some(job) => job,
                None => match rx.recv().await {
                    Some(job) => job,
                    None => break,
                },
            };

            match job {
                AsrJob::Chunk { seg, mut samples } => {
                    // 同一段后面已经排队的音频并进来，少发一次请求、也少踩一次限流；
                    // 但合并到 3 秒就停，避免攒出一个很长的片段把首字拖慢。
                    while samples.len() < 3 * defaults::SAMPLE_RATE as usize {
                        match rx.try_recv() {
                            Ok(AsrJob::Chunk { seg: s, samples: more }) if s == seg => {
                                samples.extend_from_slice(&more);
                            }
                            Ok(other) => {
                                deferred.push_back(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }

                    if std::env::var("VOICEPAD_DEBUG").is_ok() {
                        eprintln!(
                            "asr chunk seg={seg} {}ms",
                            samples.len() as u64 * 1000 / defaults::SAMPLE_RATE as u64
                        );
                    }

                    let wav = wav::encode_pcm16(&samples, defaults::SAMPLE_RATE);
                    let started = Instant::now();
                    let mut first = true;
                    let res = client
                        .transcribe(wav, |delta| {
                            if first {
                                first = false;
                                let _ = ui_tx.send(UiEvent::FirstTokenAsr {
                                    ms: started.elapsed().as_millis() as u64,
                                });
                            }
                            let _ = ui_tx.send(UiEvent::AsrAppend {
                                seg,
                                text: delta.to_owned(),
                            });
                            ctx.request_repaint();
                        })
                        .await;

                    match res {
                        Ok(text) => {
                            if std::env::var("VOICEPAD_DEBUG").is_ok() {
                                eprintln!(
                                    "asr done seg={seg} {}ms",
                                    started.elapsed().as_millis()
                                );
                            }
                            texts.entry(seg).or_default().push_str(&text);
                        }
                        Err(e) => {
                            let _ = ui_tx.send(UiEvent::Error { msg: e.to_string() });
                        }
                    }
                    ctx.request_repaint();
                }
                AsrJob::SegmentEnd { seg, samples } => {
                    let raw = if defaults::FINAL_FULL_PASS {
                        let wav = wav::encode_pcm16(&samples, defaults::SAMPLE_RATE);
                        match client.transcribe(wav, |_| {}).await {
                            Ok(t) => t,
                            Err(e) => {
                                let _ = ui_tx.send(UiEvent::Error { msg: e.to_string() });
                                texts.remove(&seg).unwrap_or_default()
                            }
                        }
                    } else {
                        texts.remove(&seg).unwrap_or_default()
                    };
                    let _ = ui_tx.send(UiEvent::SegmentFinal { seg, raw });
                    ctx.request_repaint();
                }
            }
        }
    });
}

pub fn spawn_llm(
    handle: &tokio::runtime::Handle,
    cfg: ResolvedEndpoint,
    extra: String,
    reasoning_effort: Option<String>,
    thinking: Option<String>,
    compact: bool,
    ui_tx: Sender<UiEvent>,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<LlmJob>,
    ctx: egui::Context,
) {
    handle.spawn(async move {
        let client = LlmClient::new(&cfg, &extra, reasoning_effort, thinking, compact);
        // 只有本机模型需要预热和保温；云端每次现算，别白发请求。
        let local = cfg.url.contains("127.0.0.1") || cfg.url.contains("localhost");
        if local {
            client.warmup().await;
        }

        loop {
            // 空闲超过 4 分钟就再打一次，别让 Ollama 把模型卸载掉。
            let job = match tokio::time::timeout(std::time::Duration::from_secs(240), rx.recv())
                .await
            {
                Ok(Some(job)) => job,
                Ok(None) => break,
                Err(_) => {
                    if local {
                        client.warmup().await;
                    }
                    continue;
                }
            };

            let started = Instant::now();
            let mut first = true;
            let res = client
                .revise(&job.context, &job.prev, &job.raw, |cur| {
                    if first {
                        first = false;
                        let _ = ui_tx.send(UiEvent::FirstTokenLlm {
                            ms: started.elapsed().as_millis() as u64,
                        });
                    }
                    let _ = ui_tx.send(UiEvent::RevisionTarget {
                        seg: job.seg,
                        target: cur.to_owned(),
                    });
                    ctx.request_repaint();
                })
                .await;

            match res {
                Ok(outcome) => {
                    let _ = ui_tx.send(UiEvent::RevisionDone {
                        seg: job.seg,
                        prev_snapshot: job.prev.clone(),
                        prev_new: outcome.prev_change.unwrap_or_else(|| job.prev.clone()),
                        cur: outcome.cur,
                        truncated: outcome.truncated,
                    });
                }
                Err(e) => {
                    let _ = ui_tx.send(UiEvent::Error { msg: e.to_string() });
                    let _ = ui_tx.send(UiEvent::RevisionDone {
                        seg: job.seg,
                        prev_snapshot: job.prev.clone(),
                        prev_new: job.prev.clone(),
                        cur: job.raw.clone(),
                        truncated: true,
                    });
                }
            }
            ctx.request_repaint();
        }
    });
}
