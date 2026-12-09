//! 配置读写与校验。配置文件只包含两个模型端点，其余参数在代码里。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const SAMPLE: &str = include_str!("../config.example.toml");
const KEY_ENV: &str = "MINIMAX_API_KEY";

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub asr: AsrSection,
    #[serde(default)]
    pub sherpa: Option<SherpaSection>,
    pub llm: LlmSection,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AsrSection {
    /// `minimax` 用云端接口，`sherpa` 用本机 sherpa-onnx 模型。
    #[serde(default = "default_backend")]
    pub backend: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    pub model: String,
}

fn default_backend() -> String {
    "minimax".to_owned()
}

fn default_threads() -> i32 {
    2
}

#[derive(Debug, Clone, Deserialize)]
pub struct SherpaSection {
    /// `paraformer` 或 `zipformer`。
    #[serde(default = "default_sherpa_model")]
    pub model: String,
    #[serde(default)]
    pub encoder: String,
    #[serde(default)]
    pub decoder: String,
    #[serde(default)]
    pub tokens: String,
    #[serde(default = "default_threads")]
    pub num_threads: i32,
}

fn default_sherpa_model() -> String {
    "paraformer".to_owned()
}

#[derive(Debug, Clone, Deserialize)]
pub struct LlmSection {
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    pub model: String,
    #[serde(default)]
    pub system_prompt_extra: String,
}

/// 校验通过、可以直接拼请求的配置。
#[derive(Debug, Clone)]
pub struct Resolved {
    pub asr: ResolvedEndpoint,
    pub backend: Backend,
    pub sherpa: Option<SherpaConfig>,
    pub llm: ResolvedEndpoint,
    pub system_prompt_extra: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Backend {
    Minimax,
    Sherpa,
}

#[derive(Debug, Clone)]
pub struct SherpaConfig {
    pub model: String,
    pub encoder: String,
    pub decoder: String,
    pub tokens: String,
    pub num_threads: i32,
}

#[derive(Debug, Clone)]
pub struct ResolvedEndpoint {
    pub url: String,
    pub api_key: String,
    pub model: String,
}

/// 配置文件默认放在程序旁边。
pub fn default_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("config.toml")))
        .unwrap_or_else(|| PathBuf::from("config.toml"))
}

/// 读配置；文件不存在时生成一份样例并返回错误，让界面提示用户填写。
pub fn load(path: &Path) -> Result<Config> {
    if !path.exists() {
        std::fs::write(path, SAMPLE).with_context(|| format!("无法写入 {}", path.display()))?;
        anyhow::bail!(
            "已生成配置文件 {}，请填入 api_key 后重新打开（或设置环境变量 {}）",
            path.display(),
            KEY_ENV
        );
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("无法读取 {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("{} 格式有误", path.display()))
}

impl Config {
    /// 返回所有问题；空表示通过。
    pub fn validate(&self) -> Vec<String> {
        let mut errs = Vec::new();
        let backend = self.asr.backend.trim().to_ascii_lowercase();

        match backend.as_str() {
            "sherpa" | "local" => match &self.sherpa {
                None => errs.push(
                    "asr.backend = \"sherpa\" 时需要在配置里加一个 [sherpa] 段，填模型路径".to_owned(),
                ),
                Some(s) => {
                    let model = s.model.trim().to_ascii_lowercase();
                    if model != "paraformer" && model != "zipformer" {
                        errs.push("sherpa.model 只能是 paraformer 或 zipformer".to_owned());
                    }
                    for (name, path) in [
                        ("encoder", &s.encoder),
                        ("decoder", &s.decoder),
                        ("tokens", &s.tokens),
                    ] {
                        if path.trim().is_empty() {
                            errs.push(format!("sherpa.{name} 不能为空"));
                        } else if !Path::new(path).exists() {
                            errs.push(format!("sherpa.{name} 指向的文件不存在：{path}"));
                        }
                    }
                    if s.num_threads < 1 || s.num_threads > 8 {
                        errs.push("sherpa.num_threads 取 1–8".to_owned());
                    }
                }
            },
            "" | "minimax" => {
                if !is_http_url(&self.asr.base_url) {
                    errs.push("asr.base_url 必须以 http:// 或 https:// 开头".to_owned());
                }
                if self.asr.model.trim().is_empty() {
                    errs.push("asr.model 不能为空".to_owned());
                }
                if resolve_key(&self.asr.api_key).is_none() {
                    errs.push(format!(
                        "asr.api_key 为空：请在配置里填写，或设置环境变量 {KEY_ENV}"
                    ));
                }
            }
            other => errs.push(format!(
                "asr.backend 只能是 minimax 或 sherpa，当前是 {other}"
            )),
        }

        if !is_http_url(&self.llm.base_url) {
            errs.push("llm.base_url 必须以 http:// 或 https:// 开头".to_owned());
        }
        if self.llm.model.trim().is_empty() {
            errs.push("llm.model 不能为空".to_owned());
        }
        if resolve_key(&self.llm.api_key).is_none() {
            errs.push(format!(
                "llm.api_key 为空：请在配置里填写，或设置环境变量 {KEY_ENV}"
            ));
        }
        errs
    }

    pub fn resolve(&self) -> Result<Resolved> {
        let errs = self.validate();
        if !errs.is_empty() {
            anyhow::bail!("{}", errs.join("\n"));
        }

        let backend = match self.asr.backend.trim().to_ascii_lowercase().as_str() {
            "sherpa" | "local" => Backend::Sherpa,
            _ => Backend::Minimax,
        };

        let sherpa = self.sherpa.as_ref().map(|s| SherpaConfig {
            model: s.model.trim().to_ascii_lowercase(),
            encoder: s.encoder.trim().to_owned(),
            decoder: s.decoder.trim().to_owned(),
            tokens: s.tokens.trim().to_owned(),
            num_threads: s.num_threads,
        });

        Ok(Resolved {
            asr: ResolvedEndpoint {
                url: join_url(&self.asr.base_url, "/v1/speech_to_text", &["/v1"]),
                api_key: resolve_key(&self.asr.api_key).unwrap_or_default(),
                model: self.asr.model.trim().to_owned(),
            },
            backend,
            sherpa,
            llm: ResolvedEndpoint {
                url: join_url(&self.llm.base_url, "/chat/completions", &[]),
                api_key: resolve_key(&self.llm.api_key).unwrap_or_default(),
                model: self.llm.model.trim().to_owned(),
            },
            system_prompt_extra: self.llm.system_prompt_extra.trim().to_owned(),
        })
    }
}

fn is_http_url(s: &str) -> bool {
    let s = s.trim();
    s.starts_with("http://") || s.starts_with("https://")
}

fn resolve_key(raw: &str) -> Option<String> {
    let t = raw.trim();
    if !t.is_empty() {
        return Some(t.to_owned());
    }
    std::env::var(KEY_ENV).ok().filter(|v| !v.trim().is_empty())
}

/// 把 base_url 与固定路径拼起来，容忍用户多写或少写 `/v1`。
fn join_url(base: &str, path: &str, strip: &[&str]) -> String {
    let mut b = base.trim().trim_end_matches('/').to_owned();
    for s in strip {
        if b.ends_with(s) {
            b.truncate(b.len() - s.len());
        }
    }
    format!("{b}{path}")
}

/// 界面里那个「停顿多久算说完」滑块的值，自动存在程序旁边，用户不用管。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub silence_commit_s: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            silence_commit_s: crate::defaults::SILENCE_DEFAULT_S,
        }
    }
}

pub fn settings_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name("settings.json")
}

pub fn load_settings(path: &Path) -> Settings {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_settings(path: &Path, s: &Settings) {
    if let Ok(text) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(path, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_asr_url_without_double_v1() {
        assert_eq!(
            join_url("https://api.minimax.cn", "/v1/speech_to_text", &["/v1"]),
            "https://api.minimax.cn/v1/speech_to_text"
        );
        assert_eq!(
            join_url("https://api.minimax.cn/v1", "/v1/speech_to_text", &["/v1"]),
            "https://api.minimax.cn/v1/speech_to_text"
        );
        assert_eq!(
            join_url("https://api.minimax.cn/v1", "/chat/completions", &[]),
            "https://api.minimax.cn/v1/chat/completions"
        );
    }

    #[test]
    fn rejects_bad_urls() {
        let cfg = Config {
            asr: AsrSection {
                backend: "minimax".into(),
                base_url: "api.minimax.cn".into(),
                api_key: "x".into(),
                model: "asr-1.0".into(),
            },
            sherpa: None,
            llm: LlmSection {
                base_url: "https://api.minimax.cn/v1".into(),
                api_key: "x".into(),
                model: "MiniMax-M3.1-Flash".into(),
                system_prompt_extra: String::new(),
            },
        };
        assert_eq!(cfg.validate().len(), 1);
    }

    #[test]
    fn sherpa_backend_requires_model_files() {
        let cfg = Config {
            asr: AsrSection {
                backend: "sherpa".into(),
                base_url: String::new(),
                api_key: String::new(),
                model: String::new(),
            },
            sherpa: Some(SherpaSection {
                model: "paraformer".into(),
                encoder: "C:/nope/encoder.onnx".into(),
                decoder: "C:/nope/decoder.onnx".into(),
                tokens: "C:/nope/tokens.txt".into(),
                num_threads: 2,
            }),
            llm: LlmSection {
                base_url: "https://api.minimax.cn/v1".into(),
                api_key: "x".into(),
                model: "MiniMax-M3.1-Flash".into(),
                system_prompt_extra: String::new(),
            },
        };
        let errs = cfg.validate();
        assert!(errs.iter().any(|e| e.contains("encoder")), "{errs:?}");
        assert!(!errs.iter().any(|e| e.contains("asr.api_key")), "{errs:?}");
    }
}
