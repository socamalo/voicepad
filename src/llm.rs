//! MiniMax 大语言模型修订（OpenAI 兼容 chat/completions，流式）。

use std::time::Duration;

use anyhow::{Result, anyhow};
use futures_util::StreamExt;

use crate::config::ResolvedEndpoint;
use crate::defaults;
use crate::prompt;
use crate::sse::SseDecoder;

pub struct LlmClient {
    http: reqwest::Client,
    url: String,
    api_key: String,
    model: String,
    system: String,
    reasoning_effort: Option<String>,
    thinking: Option<String>,
    compact: bool,
}

#[derive(Debug, Clone)]
pub struct ReviseOutcome {
    /// 修订后的本段正文。
    pub cur: String,
    /// 上一段需要替换成的新内容；None 表示不动。
    pub prev_change: Option<String>,
    /// 输出被截断。
    pub truncated: bool,
}

impl LlmClient {
    pub fn new(
        cfg: &ResolvedEndpoint,
        extra: &str,
        reasoning_effort: Option<String>,
        thinking: Option<String>,
        compact: bool,
    ) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(90))
            .tcp_nodelay(true)
            .build()
            .unwrap_or_default();
        Self {
            http,
            url: cfg.url.clone(),
            api_key: cfg.api_key.clone(),
            model: cfg.model.clone(),
            system: if compact {
                prompt::system_prompt_compact(extra)
            } else {
                prompt::system_prompt(extra)
            },
            reasoning_effort,
            thinking,
            compact,
        }
    }

    /// 预热：发一个最短的请求，把模型读进内存。Ollama 冷启动要几十秒，
    /// 不做这一步，第一句话的首字就要等这么久。
    pub async fn warmup(&self) -> Option<u64> {
        let started = std::time::Instant::now();
        let body = serde_json::json!({
            "model": self.model,
            "stream": false,
            "max_tokens": 1,
            "messages": [{ "role": "user", "content": "预热" }],
        });
        let res = self
            .http
            .post(&self.url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await;
        match res {
            Ok(r) if r.status().is_success() => {
                let ms = started.elapsed().as_millis() as u64;
                crate::logging::info(format!("修订模型预热完成：{ms} ms"));
                Some(ms)
            }
            Ok(r) => {
                crate::logging::warn(format!("修订模型预热返回 {}", r.status()));
                None
            }
            Err(e) => {
                crate::logging::warn(format!("修订模型预热失败：{e}"));
                None
            }
        }
    }

    /// 流式修订。`on_content` 收到的是「本段」块的实时内容。
    pub async fn revise(
        &self,
        context: &str,
        prev: &str,
        cur: &str,
        mut on_content: impl FnMut(&str) + Send,
    ) -> Result<ReviseOutcome> {
        let mut body = serde_json::json!({
            "model": self.model,
            "stream": true,
            "temperature": defaults::TEMPERATURE,
            "messages": [
                { "role": "system", "content": self.system },
                { "role": "user", "content": prompt::user_prompt(context, prev, cur) },
            ],
        });
        // 只有支持 thinking 的模型（MiniMax）才发；本机 Ollama 小模型收到会直接 400。
        if let Some(effort) = &self.reasoning_effort {
            body["reasoning_effort"] = serde_json::Value::String(effort.clone());
        }
        if let Some(kind) = &self.thinking {
            body["thinking"] = serde_json::json!({ "type": kind });
        }

        let resp = self
            .http
            .post(&self.url)
            .bearer_auth(&self.api_key)
            .header("Accept", "text/event-stream")
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    anyhow!("修订请求超时")
                } else if e.is_connect() {
                    anyhow!("连不上修订服务：{e}")
                } else {
                    anyhow!("修订请求失败：{e}")
                }
            })?;

        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(api_err(status.as_u16(), &text));
        }

        let mut stream = resp.bytes_stream();
        let mut decoder = SseDecoder::new();
        let mut raw = String::new();
        let mut truncated = false;
        let mut last_cur = String::new();

        while let Some(item) = stream.next().await {
            let bytes = item.map_err(|e| anyhow!("修订流中断：{e}"))?;
            for event in decoder.feed(&bytes) {
                if event.trim() == "[DONE]" {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&event) else {
                    continue;
                };
                if let Some(choice) = v.get("choices").and_then(|c| c.get(0)) {
                    if choice
                        .get("finish_reason")
                        .and_then(|f| f.as_str())
                        .map(|r| r == "length")
                        .unwrap_or(false)
                    {
                        truncated = true;
                    }
                    if let Some(delta) = choice.get("delta") {
                        if let Some(text) = delta.get("content").and_then(|c| c.as_str()) {
                            if !text.is_empty() {
                                raw.push_str(text);
                                let cur_now = partial_cur(&raw);
                                if cur_now != last_cur {
                                    last_cur = cur_now.clone();
                                    on_content(&cur_now);
                                }
                            }
                        }
                    }
                }
            }
        }

        Ok(finish(&raw, prev, cur, truncated, self.compact))
    }
}

/// 流式过程中从已经收到的原文里取出【本段】块的内容。
fn partial_cur(raw: &str) -> String {
    let raw = normalize_tags(raw);
    const OPEN: &str = "<本段>";
    const CLOSE: &str = "</本段>";
    if let Some(start) = raw.find(OPEN) {
        let rest = &raw[start + OPEN.len()..];
        let body = match rest.find(CLOSE) {
            Some(end) => &rest[..end],
            None => trim_partial_tag(rest, CLOSE),
        };
        return body.trim().to_owned();
    }
    // 标签还没打完
    if raw.len() <= 16 && raw.starts_with('<') {
        return String::new();
    }
    // 模型没按格式输出：整段当本段
    prompt::sanitize(&raw)
}

/// 模型偶尔会把 `【本段】` 当成标签，统一成半角尖括号再解析。
fn normalize_tags(raw: &str) -> String {
    raw.replace("【本段】", "<本段>")
        .replace("【/本段】", "</本段>")
        .replace("【上一段】", "<上一段>")
        .replace("【/上一段】", "</上一段>")
}

/// 流式输出可能停在 `<` / `</本` 这种半个标签上，先截掉，避免闪出来。
fn trim_partial_tag<'a>(body: &'a str, close: &str) -> &'a str {
    if let Some(pos) = body.rfind('<') {
        let tail = &body[pos..];
        if close.starts_with(tail) {
            return &body[..pos];
        }
    }
    body
}

fn finish(
    raw: &str,
    prev_snapshot: &str,
    raw_asr: &str,
    truncated: bool,
    compact: bool,
) -> ReviseOutcome {
    if truncated {
        return ReviseOutcome {
            cur: raw_asr.to_owned(),
            prev_change: None,
            truncated: true,
        };
    }

    // 短提示词模式：模型直接给正文，没有标签可解析。
    let (block_cur, block_prev) = if compact {
        (None::<String>, None::<String>)
    } else {
        (
            prompt::extract_block(&normalize_tags(raw), "本段").map(|s| prompt::sanitize(&s)),
            prompt::extract_block(&normalize_tags(raw), "上一段").map(|s| prompt::sanitize(&s)),
        )
    };

    let cur = match block_cur {
        Some(c) => c,
        None => prompt::sanitize(raw),
    };

    // 标签没清干净：宁可保留识别原文，也不把「修订后的本段：」这类东西写进正文。
    if cur.contains("本段>") || cur.contains("上一段>") || cur.contains("修订后的本段") {
        return ReviseOutcome {
            cur: raw_asr.to_owned(),
            prev_change: None,
            truncated: false,
        };
    }

    let prev_change = match block_prev {
        Some(p) if p.trim() != prev_snapshot.trim() && !p.trim().is_empty() => Some(p),
        _ => None,
    };

    // 空本段：只有上一段确实被改动时才接受
    if cur.trim().is_empty() {
        return ReviseOutcome {
            cur: String::new(),
            prev_change,
            truncated: false,
        };
    }

    // 长度兜底
    let raw_chars = raw_asr.chars().count().max(1);
    let cur_chars = cur.chars().count();
    let too_long = cur_chars as f32 > raw_chars as f32 * defaults::LLM_MAX_GROWTH;
    let too_short = raw_chars >= defaults::LLM_MIN_SHRINK_RAW_CHARS
        && cur_chars < raw_chars / defaults::LLM_MIN_SHRINK_DIV;
    if too_long || too_short {
        return ReviseOutcome {
            cur: raw_asr.to_owned(),
            prev_change: None,
            truncated: true,
        };
    }

    ReviseOutcome {
        cur,
        prev_change,
        truncated: false,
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
        401 => "密钥无效，检查 llm.api_key",
        402 => "账户余额不足",
        429 => "触发限流，稍后重试",
        500..=599 => "服务端错误",
        _ => "请求失败",
    };
    anyhow!("{hint}（{status}）：{detail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_extraction_handles_incomplete_tags() {
        assert_eq!(partial_cur("<本"), "");
        assert_eq!(partial_cur("<本段>\n你好"), "你好");
        assert_eq!(partial_cur("<本段>\n你好。\n</本段>"), "你好。");
        assert_eq!(partial_cur("<本段>\n你好。\n</本"), "你好。");
        assert_eq!(partial_cur("<本段>\n你好。\n<"), "你好。");
        assert_eq!(partial_cur("你好。"), "你好。");
    }

    #[test]
    fn accepts_fullwidth_brackets() {
        assert_eq!(partial_cur("【本段】\n你好"), "你好");
        let out = finish(
            "【本段】\n你好。\n【/本段】\n【上一段】\n旧文。\n【/上一段】",
            "旧文。",
            "raw",
            false,
            false,
        );
        assert_eq!(out.cur, "你好。");
        assert_eq!(out.prev_change, None);
    }

    #[test]
    fn correction_of_previous_paragraph() {
        let out = finish(
            "<本段>\n\n</本段>\n<上一段>\n中午吃饭就是八合里。\n</上一段>",
            "中午吃饭就是把合理。",
            "八是数字的八",
            false,
            false,
        );
        assert_eq!(out.cur, "");
        assert_eq!(out.prev_change.as_deref(), Some("中午吃饭就是八合里。"));
    }

    #[test]
    fn rejects_runaway_output() {
        let raw = "今天开会";
        let out = finish(
            "<本段>\n今天开会。这是一段非常长的扩写内容，远超原文长度。\n</本段>",
            "",
            raw,
            false,
            false,
        );
        assert_eq!(out.cur, raw);
    }

    #[test]
    fn accepts_heavy_cleanup() {
        let raw = "中午吃饭就是把合理，八是数字的八，合是合作的何，里是公里的里";
        let out = finish("<本段>\n中午吃饭就是八合里。\n</本段>", "", raw, false, false);
        assert_eq!(out.cur, "中午吃饭就是八合里。");
    }
}
