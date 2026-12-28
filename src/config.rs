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

/// 一段说完后补多少毫秒静音。流式模型要凑够一个块才会吐出最后几个字，
/// 补不够就会把句尾吞掉。
pub const DEFAULT_TAIL_PAD_MS: u32 = 500;

/// 预置的本机识别模型：`preset` 名 → (模型族, 模型目录名, 收尾静音毫秒)。
/// 目录名拼在 `root` 下面。
const PRESETS: &[(&str, &str, &str, u32)] = &[
    // 纯中文：最快。英文按发音猜，OpenAI 会被听成「O喷AI」。
    (
        "zh",
        "ctc",
        "sherpa-onnx-streaming-zipformer-ctc-multi-zh-hans-int8-2023-12-13",
        500,
    ),
    // 中英混说：英文认得出原样拼写，速度与纯中文相当。
    // 分块 480 ms 的模型要补够两个块（1000 ms 以上）才吐得出句尾。
    (
        "zh-en",
        "zipformer",
        "sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-int8-2026-06-05",
        1200,
    ),
];

/// 预置名列表，写错时告诉用户有哪些可选。
fn preset_names() -> String {
    PRESETS
        .iter()
        .map(|(n, ..)| *n)
        .collect::<Vec<_>>()
        .join(" / ")
}

#[derive(Debug, Clone, Deserialize)]
pub struct SherpaSection {
    /// 预置模型名（zh / zh-en）。填了就用预置的模型族、目录与收尾静音，
    /// 下面的 model / dir 不再作数。
    #[serde(default)]
    pub preset: String,
    /// 模型根目录，预置的模型目录拼在它下面。
    #[serde(default = "default_root")]
    pub root: String,
    /// `paraformer` 或 `zipformer`。
    #[serde(default = "default_sherpa_model")]
    pub model: String,
    /// 模型目录；填了它就不必逐个写下面几个路径，程序自己找。
    #[serde(default)]
    pub dir: String,
    /// CTC 模型只有一个 onnx 文件，路径填这里。
    #[serde(default)]
    pub ctc_model: String,
    #[serde(default)]
    pub encoder: String,
    #[serde(default)]
    pub decoder: String,
    /// 只有 zipformer 需要 joiner。
    #[serde(default)]
    pub joiner: String,
    #[serde(default)]
    pub tokens: String,
    #[serde(default = "default_threads")]
    pub num_threads: i32,
    /// 一段说完后补多少毫秒静音；留空用预置的值。
    #[serde(default)]
    pub tail_pad_ms: Option<u32>,
}

fn default_sherpa_model() -> String {
    "paraformer".to_owned()
}

fn default_root() -> String {
    "C:/models".to_owned()
}

#[derive(Debug, Clone, Deserialize)]
pub struct LlmSection {
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    pub model: String,
    /// 推理深度：MiniMax 这类支持 thinking 的模型用 "low" 最快；
    /// 本机 Ollama 的小模型不认这个参数，留空即不发送。
    #[serde(default = "default_reasoning_effort")]
    pub reasoning_effort: String,
    /// 思考开关：留空不发送；"disabled" 关闭 thinking（MiniMax-M3 支持，直接跳过思考，
    /// 比 M3.1-Flash 的强制思考快很多）；"adaptive" 开启。
    #[serde(default)]
    pub thinking: String,
    /// 用短提示词、只输出正文：本机小模型专用，提示词越短首字越快。
    #[serde(default)]
    pub compact: bool,
    #[serde(default)]
    pub system_prompt_extra: String,
}

fn default_reasoning_effort() -> String {
    crate::defaults::REASONING_EFFORT.to_owned()
}

/// 校验通过、可以直接拼请求的配置。
#[derive(Debug, Clone)]
pub struct Resolved {
    pub asr: ResolvedEndpoint,
    pub backend: Backend,
    pub sherpa: Option<SherpaConfig>,
    pub llm: ResolvedEndpoint,
    pub system_prompt_extra: String,
    /// None 表示不发这个字段（本机小模型不认）。
    pub reasoning_effort: Option<String>,
    /// None 表示不发 thinking 字段。
    pub thinking: Option<String>,
    pub compact: bool,
    /// 用了哪个预置模型；没写 preset 就是 None。
    pub sherpa_preset: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Backend {
    Minimax,
    Sherpa,
}

#[derive(Debug, Clone)]
pub struct SherpaConfig {
    pub model: String,
    pub ctc_model: String,
    pub encoder: String,
    pub decoder: String,
    pub joiner: String,
    pub tokens: String,
    pub num_threads: i32,
    /// 一段说完后补多少毫秒静音，把句尾逼出来。
    pub tail_pad_ms: u32,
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
    /// 把 [sherpa] 段整理成最终模型路径：给了 dir 就从目录里找文件；
    /// 给了 preset 就整套用预置的（模型族、目录、收尾静音）。
    fn effective_sherpa(&self) -> Option<SherpaConfig> {
        let s = self.sherpa.as_ref()?;
        let mut cfg = SherpaConfig {
            model: s.model.trim().to_ascii_lowercase(),
            ctc_model: s.ctc_model.trim().to_owned(),
            encoder: s.encoder.trim().to_owned(),
            decoder: s.decoder.trim().to_owned(),
            joiner: s.joiner.trim().to_owned(),
            tokens: s.tokens.trim().to_owned(),
            num_threads: s.num_threads,
            tail_pad_ms: s.tail_pad_ms.unwrap_or(DEFAULT_TAIL_PAD_MS),
        };

        let name = s.preset.trim().to_ascii_lowercase();
        match PRESETS.iter().find(|(n, ..)| *n == name) {
            Some((_, model, dir_name, pad)) => {
                // 预置说了算：模型族、目录、收尾静音都用预置的，
                // 下面手填的模型路径不参与，免得跟预置串味。
                cfg.model = (*model).to_owned();
                cfg.tail_pad_ms = s.tail_pad_ms.unwrap_or(*pad);
                cfg.ctc_model.clear();
                cfg.encoder.clear();
                cfg.decoder.clear();
                cfg.joiner.clear();
                cfg.tokens.clear();
                let root = s.root.trim().trim_end_matches(['/', '\\']);
                fill_from_dir(&format!("{root}/{dir_name}"), &mut cfg);
            }
            None => {
                let dir = s.dir.trim();
                if !dir.is_empty() {
                    fill_from_dir(dir, &mut cfg);
                }
            }
        }
        Some(cfg)
    }

    /// 返回所有问题；空表示通过。
    pub fn validate(&self) -> Vec<String> {
        let mut errs = Vec::new();
        let backend = self.asr.backend.trim().to_ascii_lowercase();

        match backend.as_str() {
            "sherpa" | "local" => {
                // 预置名要认得，模型目录也要在；预置不对就别再报下面的文件缺失了。
                let mut preset_bad = false;
                if let Some(s) = self.sherpa.as_ref() {
                    let name = s.preset.trim().to_ascii_lowercase();
                    if !name.is_empty() {
                        match PRESETS.iter().find(|(n, ..)| *n == name) {
                            Some((_, _, dir_name, _)) => {
                                let root = s.root.trim().trim_end_matches(['/', '\\']);
                                let dir = format!("{root}/{dir_name}");
                                if !Path::new(&dir).is_dir() {
                                    errs.push(format!(
                                        "sherpa.preset = \"{name}\" 的模型目录不存在：{dir}"
                                    ));
                                    preset_bad = true;
                                }
                            }
                            None => {
                                errs.push(format!(
                                    "sherpa.preset 只能是 {}，当前是 {name}",
                                    preset_names()
                                ));
                                preset_bad = true;
                            }
                        }
                    }
                }
                if preset_bad {
                    // 预置没解析出来，后面的文件检查只会重复报错。
                } else {
                match self.effective_sherpa() {
                    None => errs.push(
                        "asr.backend = \"sherpa\" 时需要在配置里加一个 [sherpa] 段，填模型路径或目录"
                            .to_owned(),
                    ),
                    Some(s) => {
                        if !matches!(s.model.as_str(), "ctc" | "paraformer" | "zipformer") {
                            errs.push("sherpa.model 只能是 ctc、paraformer 或 zipformer".to_owned());
                        }
                        if s.model == "ctc" {
                            // CTC 模型只有一个 onnx 文件，外加词表。
                            for (name, path) in
                                [("ctc_model", &s.ctc_model), ("tokens", &s.tokens)]
                            {
                                if path.trim().is_empty() {
                                    errs.push(format!(
                                        "sherpa.{name} 没有找到（检查 sherpa.dir）"
                                    ));
                                } else if !Path::new(path).exists() {
                                    errs.push(format!(
                                        "sherpa.{name} 指向的文件不存在：{path}"
                                    ));
                                }
                            }
                        } else {
                            for (name, path) in [
                                ("encoder", &s.encoder),
                                ("decoder", &s.decoder),
                                ("tokens", &s.tokens),
                            ] {
                                if path.trim().is_empty() {
                                    errs.push(format!(
                                        "sherpa.{name} 没有找到（检查 sherpa.dir）"
                                    ));
                                } else if !Path::new(path).exists() {
                                    errs.push(format!(
                                        "sherpa.{name} 指向的文件不存在：{path}"
                                    ));
                                }
                            }
                            if s.model == "zipformer" {
                                if s.joiner.trim().is_empty() {
                                    errs.push("sherpa.joiner 没有找到（检查 sherpa.dir）".to_owned());
                                } else if !Path::new(&s.joiner).exists() {
                                    errs.push(format!(
                                        "sherpa.joiner 指向的文件不存在：{}",
                                        s.joiner
                                    ));
                                }
                            }
                        }
                        if s.num_threads < 1 || s.num_threads > 8 {
                            errs.push("sherpa.num_threads 取 1–8".to_owned());
                        }
                    }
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
        let thinking = self.llm.thinking.trim().to_ascii_lowercase();
        if self.llm.model.to_ascii_lowercase().contains("3.1-flash")
            && thinking == "disabled"
        {
            errs.push(
                "llm.thinking = \"disabled\" 不被 MiniMax-M3.1-Flash 支持（会返回 400）；\
                 想关闭思考请把 llm.model 换成 MiniMax-M3，或用 reasoning_effort 调低思考深度"
                    .to_owned(),
            );
        } else if !thinking.is_empty()
            && !matches!(thinking.as_str(), "disabled" | "adaptive" | "enabled")
        {
            errs.push("llm.thinking 只能是 disabled、adaptive、enabled 或留空".to_owned());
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

        let sherpa = self.effective_sherpa();
        let sherpa_preset = self
            .sherpa
            .as_ref()
            .map(|s| s.preset.trim().to_ascii_lowercase())
            .filter(|n| !n.is_empty());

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
            reasoning_effort: {
                let e = self.llm.reasoning_effort.trim();
                if e.is_empty() { None } else { Some(e.to_owned()) }
            },
            thinking: {
                let t = self.llm.thinking.trim();
                if t.is_empty() { None } else { Some(t.to_owned()) }
            },
            compact: self.llm.compact,
            sherpa_preset,
        })
    }
}

/// 从模型目录里按文件名找 encoder / decoder / joiner / tokens。
fn fill_from_dir(dir: &str, cfg: &mut SherpaConfig) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<String> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();

    let base = dir.trim_end_matches(['/', '\\']);
    let pick = |prefix: &str| -> Option<String> {
        let mut candidates: Vec<&String> = files
            .iter()
            .filter(|f| {
                let lower = f.to_lowercase();
                lower.starts_with(prefix) && lower.ends_with(".onnx")
            })
            .collect();
        candidates.sort_by_key(|f| {
            let lower = f.to_lowercase();
            (!lower.contains("int8"), f.len())
        });
        candidates.first().map(|f| format!("{base}/{f}"))
    };

    if cfg.encoder.trim().is_empty() {
        cfg.encoder = pick("encoder").unwrap_or_default();
    }
    if cfg.decoder.trim().is_empty() {
        cfg.decoder = pick("decoder").unwrap_or_default();
    }
    if cfg.joiner.trim().is_empty() {
        cfg.joiner = pick("joiner").unwrap_or_default();
    }
    // CTC 模型就一个文件，名字有两种：
    //   model.int8.onnx（2025-06-30 那批）
    //   ctc-epoch-*.int8.onnx（multi-zh-hans / ctc-small 那批）
    if cfg.ctc_model.trim().is_empty() {
        cfg.ctc_model = pick("model")
            .or_else(|| pick("ctc"))
            .unwrap_or_default();
    }
    if cfg.tokens.trim().is_empty() {
        if let Some(tokens) = files.iter().find(|f| f.eq_ignore_ascii_case("tokens.txt")) {
            cfg.tokens = format!("{base}/{tokens}");
        }
    }
}

fn is_http_url(s: &str) -> bool {    let s = s.trim();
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
                reasoning_effort: String::new(),
                thinking: String::new(),
                compact: false,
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
                preset: String::new(),
                root: "C:/models".into(),
                model: "paraformer".into(),
                dir: String::new(),
                ctc_model: String::new(),
                encoder: "C:/nope/encoder.onnx".into(),
                decoder: "C:/nope/decoder.onnx".into(),
                joiner: String::new(),
                tokens: "C:/nope/tokens.txt".into(),
                num_threads: 2,
                tail_pad_ms: None,
            }),
            llm: LlmSection {
                base_url: "https://api.minimax.cn/v1".into(),
                api_key: "x".into(),
                model: "MiniMax-M3.1-Flash".into(),
                system_prompt_extra: String::new(),
                reasoning_effort: String::new(),
                thinking: String::new(),
                compact: false,
            },
        };
        let errs = cfg.validate();
        assert!(errs.iter().any(|e| e.contains("encoder")), "{errs:?}");
        assert!(!errs.iter().any(|e| e.contains("asr.api_key")), "{errs:?}");
    }

    #[test]
    fn ctc_backend_wants_one_model_file() {
        let cfg = Config {
            asr: AsrSection {
                backend: "sherpa".into(),
                base_url: String::new(),
                api_key: String::new(),
                model: String::new(),
            },
            sherpa: Some(SherpaSection {
                preset: String::new(),
                root: "C:/models".into(),
                model: "ctc".into(),
                dir: String::new(),
                ctc_model: "C:/nope/model.int8.onnx".into(),
                encoder: String::new(),
                decoder: String::new(),
                joiner: String::new(),
                tokens: "C:/nope/tokens.txt".into(),
                num_threads: 2,
                tail_pad_ms: None,
            }),
            llm: LlmSection {
                base_url: "https://api.minimax.cn/v1".into(),
                api_key: "x".into(),
                model: "MiniMax-M3.1-Flash".into(),
                system_prompt_extra: String::new(),
                reasoning_effort: String::new(),
                thinking: String::new(),
                compact: false,
            },
        };
        let errs = cfg.validate();
        // CTC 不需要 encoder/decoder/joiner，只报模型文件与词表。
        assert!(errs.iter().any(|e| e.contains("ctc_model")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("tokens")), "{errs:?}");
        assert!(!errs.iter().any(|e| e.contains("encoder")), "{errs:?}");
        assert!(!errs.iter().any(|e| e.contains("joiner")), "{errs:?}");
    }

    fn preset_config(name: &str) -> Config {
        Config {
            asr: AsrSection {
                backend: "sherpa".into(),
                base_url: String::new(),
                api_key: String::new(),
                model: String::new(),
            },
            sherpa: Some(SherpaSection {
                preset: name.into(),
                root: "C:/models".into(),
                model: String::new(),
                dir: String::new(),
                ctc_model: String::new(),
                encoder: String::new(),
                decoder: String::new(),
                joiner: String::new(),
                tokens: String::new(),
                num_threads: 2,
                tail_pad_ms: None,
            }),
            llm: LlmSection {
                base_url: "https://api.minimax.cn/v1".into(),
                api_key: "x".into(),
                model: "MiniMax-M3.1-Flash".into(),
                system_prompt_extra: String::new(),
                reasoning_effort: String::new(),
                thinking: String::new(),
                compact: false,
            },
        }
    }

    #[test]
    fn unknown_preset_is_reported() {
        let errs = preset_config("zh-jp").validate();
        assert!(errs.iter().any(|e| e.contains("preset")), "{errs:?}");
    }

    #[test]
    fn preset_picks_model_family_and_tail_pad() {
        let cfg = preset_config("zh-en");
        let s = cfg.effective_sherpa().expect("有 [sherpa] 段");
        assert_eq!(s.model, "zipformer");
        // 分块大的模型要补更多静音才吐得出句尾。
        assert!(s.tail_pad_ms >= 1000, "{}", s.tail_pad_ms);
    }

    #[test]
    fn preset_overrides_explicit_model_and_dir() {
        let mut cfg = preset_config("zh");
        if let Some(s) = cfg.sherpa.as_mut() {
            s.model = "zipformer".into();
            s.dir = "C:/somewhere/else".into();
        }
        let s = cfg.effective_sherpa().expect("有 [sherpa] 段");
        assert_eq!(s.model, "ctc");
    }
}
