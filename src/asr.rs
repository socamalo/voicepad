//! MiniMax 语音识别：multipart 上传 + SSE 增量返回。
//!
//! 接口按连接数限流（429 / conn limit），所以：请求串行、响应读到底让连接回到池里、
//! 还没吐出任何字就失败的请求自动退避重试。

use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};

use crate::config::ResolvedEndpoint;
use crate::defaults;
use crate::sse::SseDecoder;

pub struct AsrClient {
    http: reqwest::Client,
    url: String,
    api_key: String,
    model: String,
}

struct Failure {
    message: String,
    retryable: bool,
}

impl AsrClient {
    pub fn new(cfg: &ResolvedEndpoint) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(180))
            .tcp_nodelay(true)
            .build()
            .unwrap_or_default();
        Self {
            http,
            url: cfg.url.clone(),
            api_key: cfg.api_key.clone(),
            model: cfg.model.clone(),
        }
    }

    /// 上传一段 WAV，边收增量边回调。返回整段识别文本。
    pub async fn transcribe(
        &self,
        wav: Vec<u8>,
        mut on_delta: impl FnMut(&str) + Send,
    ) -> Result<String> {
        let mut attempt = 0u32;

        loop {
            attempt += 1;
            let mut emitted = false;
            let mut emit = |delta: &str| {
                emitted = true;
                on_delta(delta);
            };
            let result = self.once(&wav, &mut emit).await;

            match result {
                Ok(text) => return Ok(text),
                Err(failure) => {
                    // 只有在还没吐出任何字时才重试，避免界面上出现重复文本。
                    if failure.retryable && !emitted && attempt < 3 {
                        tokio::time::sleep(Duration::from_millis(600 * attempt as u64)).await;
                        continue;
                    }
                    return Err(anyhow!(failure.message));
                }
            }
        }
    }

    async fn once(
        &self,
        wav: &[u8],
        on_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<String, Failure> {
        let part = Part::bytes(wav.to_vec())
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .map_err(|e| Failure {
                message: format!("构造上传内容失败：{e}"),
                retryable: false,
            })?;
        let form = Form::new()
            .text("model", self.model.clone())
            .text("stream", "true")
            .part("file", part);

        let mut req = self
            .http
            .post(&self.url)
            .bearer_auth(&self.api_key)
            .header("Accept", "text/event-stream")
            .multipart(form);
        if !defaults::LANGUAGE.trim().is_empty() {
            req = req.header("language", defaults::LANGUAGE);
        }

        let resp = req.send().await.map_err(|e| Failure {
            message: if e.is_timeout() {
                "识别请求超时".to_owned()
            } else if e.is_connect() {
                format!("连不上识别服务：{e}")
            } else {
                format!("识别请求失败：{e}")
            },
            retryable: e.is_timeout() || e.is_connect(),
        })?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            let retryable = status.as_u16() == 429 || status.is_server_error();
            return Err(Failure {
                message: api_message(status.as_u16(), &body),
                retryable,
            });
        }

        let mut stream = resp.bytes_stream();
        let mut decoder = SseDecoder::new();
        let mut text = String::new();
        let mut finished = false;
        let mut finished_at: Option<Instant> = None;

        while let Some(item) = stream.next().await {
            let bytes = match item {
                Ok(b) => b,
                Err(e) => {
                    return Err(Failure {
                        message: format!("识别流中断：{e}"),
                        retryable: false,
                    });
                }
            };

            for event in decoder.feed(&bytes) {
                if finished || event.trim() == "[DONE]" {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&event) else {
                    continue;
                };
                if let Some(delta) = value.get("delta").and_then(|d| d.as_str()) {
                    if !delta.is_empty() {
                        text.push_str(delta);
                        on_delta(delta);
                    }
                }
                if value
                    .get("finish")
                    .and_then(|f| f.as_bool())
                    .unwrap_or(false)
                {
                    finished = true;
                    finished_at = Some(Instant::now());
                }
            }

            // finish 之后继续把响应读到底，连接才能干净地回到池里，
            // 否则服务端会短暂认为还占着一个连接（conn limit）。
            if let Some(at) = finished_at {
                if at.elapsed() > Duration::from_secs(2) {
                    break;
                }
            }
        }

        if !finished && text.is_empty() {
            return Err(Failure {
                message: "识别没有返回内容，请检查网络或密钥".to_owned(),
                retryable: true,
            });
        }
        Ok(text)
    }
}

fn api_message(status: u16, body: &str) -> String {
    let detail = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .map(|s| s.to_owned())
        })
        .unwrap_or_else(|| body.chars().take(200).collect());

    let hint = match status {
        400 => "参数错误",
        401 => "密钥无效，检查 asr.api_key",
        402 => "账户余额不足",
        413 => "音频超过 50 MB",
        422 => "音频内容被判定为敏感",
        429 => "识别接口限流",
        500..=599 => "服务端错误",
        _ => "请求失败",
    };
    format!("{hint}（{status}）：{detail}")
}
