//! MiniMax 语音识别：multipart 上传 + SSE 增量返回。

use std::time::Duration;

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
        let part = Part::bytes(wav)
            .file_name("audio.wav")
            .mime_str("audio/wav")?;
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

        let resp = req.send().await.map_err(net_err)?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(api_err(status.as_u16(), &body));
        }

        let mut stream = resp.bytes_stream();
        let mut decoder = SseDecoder::new();
        let mut text = String::new();
        let mut finished = false;

        while let Some(item) = stream.next().await {
            let bytes = item.map_err(net_err)?;
            for event in decoder.feed(&bytes) {
                if event.trim() == "[DONE]" {
                    finished = true;
                    break;
                }
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&event) else {
                    continue;
                };
                if let Some(delta) = v.get("delta").and_then(|d| d.as_str()) {
                    if !delta.is_empty() {
                        text.push_str(delta);
                        on_delta(delta);
                    }
                }
                if v.get("finish").and_then(|f| f.as_bool()).unwrap_or(false) {
                    finished = true;
                }
            }
            if finished {
                break;
            }
        }

        if !finished && text.is_empty() {
            return Err(anyhow!("识别没有返回内容，请检查网络或密钥"));
        }
        Ok(text)
    }
}

fn net_err(e: reqwest::Error) -> anyhow::Error {
    if e.is_timeout() {
        anyhow!("识别请求超时")
    } else if e.is_connect() {
        anyhow!("连不上识别服务：{e}")
    } else {
        anyhow!("识别请求失败：{e}")
    }
}

fn api_err(status: u16, body: &str) -> anyhow::Error {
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
        429 => "触发限流，稍后重试",
        500..=599 => "服务端错误",
        _ => "请求失败",
    };
    anyhow!("{hint}（{status}）：{detail}")
}
