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
    pub tinyasr: Option<TinyAsrSection>,
    pub llm: LlmSection,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AsrSection {
    /// `minimax` 用云端接口，`tinyasr` 用本机 tinyasr 模型。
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

fn default_threads() -> usize {
    4
}

/// 预置的本机识别模型：`preset` 名 → (模型文件, 语言代码)。
/// 模型文件拼在 `root` 下面。
///
/// tinyasr 每次识别只接受一种语言；中文模型能处理中文里夹带的英文术语，
/// 纯英文音频用 `en` 模型。
const PRESETS: &[(&str, &str, &str)] = &[
    // 中文（含英文术语）：中文语音里夹 OpenAI / GitHub / FSD 这类词。
    ("zh", "zh.tzf", "zh-Hans"),
    // 纯英文：用 en-es-it-pt 多语包里的英文。
    ("en", "en-es-it-pt.tzf", "en"),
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
pub struct TinyAsrSection {
    /// 预置模型名（zh / en）。填了就用预置的模型文件与语言代码，
    /// 下面的 model / lang 不再作数。
    #[serde(default)]
    pub preset: String,
    /// 模型根目录，预置的模型文件与默认的 vad / para 都拼在它下面。
    #[serde(default = "default_tiny_root")]
    pub root: String,
    /// 识别模型文件，绝对路径或相对 root 的文件名。
    #[serde(default)]
    pub model: String,
    /// 语言代码，如 `zh-Hans`、`en`；要与模型文件匹配。
    #[serde(default)]
    pub lang: String,
    /// Silero VAD 的 onnx 文件；留空用 root 下的 `silero_vad.onnx`。
    #[serde(default)]
    pub vad: String,
    /// 段落模型 `.tpar`；留空用 root 下的 `tinypar.tpar`（不存在就不用），
    /// 填 `off` 明确关闭。
    #[serde(default)]
    pub para: String,
    #[serde(default = "default_threads")]
    pub num_threads: usize,
}

fn default_tiny_root() -> String {
    "C:/models/tinyasr".to_owned()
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
    pub tinyasr: Option<TinyAsrConfig>,
    pub llm: ResolvedEndpoint,
    pub system_prompt_extra: String,
    /// None 表示不发这个字段（本机小模型不认）。
    pub reasoning_effort: Option<String>,
    /// None 表示不发 thinking 字段。
    pub thinking: Option<String>,
    pub compact: bool,
    /// 用了哪个预置模型；没写 preset 就是 None。
    pub tinyasr_preset: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Backend {
    Minimax,
    TinyAsr,
}

#[derive(Debug, Clone)]
pub struct TinyAsrConfig {
    /// 识别模型文件的完整路径。
    pub model_path: String,
    /// 文件名，给日志和界面显示用。
    pub model_label: String,
    /// 语言代码（zh-Hans / en / ...）。
    pub lang: String,
    /// Silero VAD onnx 路径。
    pub vad_path: String,
    /// 段落模型路径；None 表示不用。
    pub para_path: Option<String>,
    pub num_threads: usize,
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
    /// 把 [tinyasr] 段整理成最终模型路径与语言代码：给了 preset 就整套用预置的
    /// （模型文件、语言代码），否则用手填的 model / lang。
    fn effective_tinyasr(&self) -> Option<TinyAsrConfig> {
        let s = self.tinyasr.as_ref()?;
        let root = s.root.trim().trim_end_matches(['/', '\\']);
        let name = s.preset.trim().to_ascii_lowercase();
        let (model_file, lang) = match PRESETS.iter().find(|(n, ..)| *n == name) {
            Some((_, m, l)) => ((*m).to_owned(), (*l).to_owned()),
            None => (s.model.trim().to_owned(), s.lang.trim().to_owned()),
        };
        let resolve_path = |p: &str| -> String {
            let p = p.trim();
            if Path::new(p).is_absolute() {
                p.to_owned()
            } else {
                format!("{root}/{p}")
            }
        };
        let model_path = resolve_path(&model_file);
        let model_label = Path::new(&model_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| model_file.clone());
        let vad = s.vad.trim();
        let vad_path = if vad.is_empty() {
            format!("{root}/silero_vad.onnx")
        } else {
            resolve_path(vad)
        };
        let para = s.para.trim();
        let para_path = if para.eq_ignore_ascii_case("off") || para.eq_ignore_ascii_case("none") {
            None
        } else if para.is_empty() {
            let p = format!("{root}/tinypar.tpar");
            Path::new(&p).is_file().then_some(p)
        } else {
            Some(resolve_path(para))
        };
        Some(TinyAsrConfig {
            model_path,
            model_label,
            lang,
            vad_path,
            para_path,
            num_threads: s.num_threads,
        })
    }

    /// 返回所有问题；空表示通过。
    pub fn validate(&self) -> Vec<String> {
        let mut errs = Vec::new();
        let backend = self.asr.backend.trim().to_ascii_lowercase();

        match backend.as_str() {
            "tinyasr" | "local" => {
                let s = match self.tinyasr.as_ref() {
                    None => {
                        errs.push(
                            "asr.backend = \"tinyasr\" 时需要在配置里加一个 [tinyasr] 段，填 preset 或 model + lang"
                                .to_owned(),
                        );
                        return errs;
                    }
                    Some(s) => s,
                };
                let name = s.preset.trim().to_ascii_lowercase();
                if !name.is_empty() {
                    if !PRESETS.iter().any(|(n, ..)| *n == name) {
                        errs.push(format!(
                            "tinyasr.preset 只能是 {}，当前是 {name}",
                            preset_names()
                        ));
                    }
                } else {
                    if s.model.trim().is_empty() {
                        errs.push("tinyasr.model 不能为空（或填 preset）".to_owned());
                    }
                    if s.lang.trim().is_empty() {
                        errs.push("tinyasr.lang 不能为空（或填 preset）".to_owned());
                    }
                }
                if let Some(cfg) = self.effective_tinyasr() {
                    if !cfg.model_path.trim().is_empty() && !Path::new(&cfg.model_path).is_file() {
                        errs.push(format!(
                            "tinyasr 模型文件不存在：{}",
                            cfg.model_path
                        ));
                    }
                    if !Path::new(&cfg.vad_path).is_file() {
                        errs.push(format!(
                            "tinyasr.vad 文件不存在：{}",
                            cfg.vad_path
                        ));
                    }
                    if let Some(p) = &cfg.para_path {
                        if !Path::new(p).is_file() {
                            errs.push(format!("tinyasr.para 文件不存在：{p}"));
                        }
                    }
                }
                if s.num_threads < 1 || s.num_threads > 8 {
                    errs.push("tinyasr.num_threads 取 1–8".to_owned());
                }
            }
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
                "asr.backend 只能是 minimax 或 tinyasr，当前是 {other}"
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
            "tinyasr" | "local" => Backend::TinyAsr,
            _ => Backend::Minimax,
        };

        let tinyasr = self.effective_tinyasr();
        let tinyasr_preset = self
            .tinyasr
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
            tinyasr,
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
            tinyasr_preset,
        })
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

    fn llm_section() -> LlmSection {
        LlmSection {
            base_url: "https://api.minimax.cn/v1".into(),
            api_key: "x".into(),
            model: "MiniMax-M3.1-Flash".into(),
            system_prompt_extra: String::new(),
            reasoning_effort: String::new(),
            thinking: String::new(),
            compact: false,
        }
    }

    fn tiny_section() -> TinyAsrSection {
        TinyAsrSection {
            preset: String::new(),
            root: "C:/models/tinyasr".into(),
            model: String::new(),
            lang: String::new(),
            vad: String::new(),
            para: String::new(),
            num_threads: 4,
        }
    }

    fn tiny_config(section: TinyAsrSection) -> Config {
        Config {
            asr: AsrSection {
                backend: "tinyasr".into(),
                base_url: String::new(),
                api_key: String::new(),
                model: String::new(),
            },
            tinyasr: Some(section),
            llm: llm_section(),
        }
    }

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
            tinyasr: None,
            llm: llm_section(),
        };
        assert_eq!(cfg.validate().len(), 1);
    }

    #[test]
    fn tinyasr_backend_requires_model_files() {
        let mut s = tiny_section();
        s.model = "C:/nope/zh.tzf".into();
        s.lang = "zh-Hans".into();
        s.vad = "C:/nope/vad.onnx".into();
        let errs = tiny_config(s).validate();
        assert!(errs.iter().any(|e| e.contains("模型文件不存在")), "{errs:?}");
        assert!(errs.iter().any(|e| e.contains("vad 文件不存在")), "{errs:?}");
        assert!(!errs.iter().any(|e| e.contains("asr.api_key")), "{errs:?}");
    }

    #[test]
    fn unknown_preset_is_reported() {
        let mut s = tiny_section();
        s.preset = "zh-jp".into();
        let errs = tiny_config(s).validate();
        assert!(errs.iter().any(|e| e.contains("preset")), "{errs:?}");
    }

    #[test]
    fn preset_picks_model_and_lang() {
        let mut s = tiny_section();
        s.preset = "zh".into();
        let cfg = tiny_config(s);
        let t = cfg.effective_tinyasr().expect("有 [tinyasr] 段");
        assert!(t.model_path.ends_with("zh.tzf"), "{}", t.model_path);
        assert_eq!(t.lang, "zh-Hans");
        assert!(t.vad_path.ends_with("silero_vad.onnx"), "{}", t.vad_path);
        assert!(t.para_path.is_some());
        assert!(cfg.validate().is_empty(), "{:?}", cfg.validate());
    }

    #[test]
    fn preset_overrides_explicit_model_and_lang() {
        let mut s = tiny_section();
        s.preset = "en".into();
        s.model = "C:/somewhere/zh.tzf".into();
        s.lang = "zh-Hans".into();
        let t = tiny_config(s).effective_tinyasr().expect("有 [tinyasr] 段");
        assert_eq!(t.model_label, "en-es-it-pt.tzf");
        assert_eq!(t.lang, "en");
    }

    #[test]
    fn explicit_model_and_lang_used_without_preset() {
        let mut s = tiny_section();
        s.model = "C:/models/tinyasr/zh.tzf".into();
        s.lang = "zh-Hans".into();
        s.para = "off".into();
        let t = tiny_config(s).effective_tinyasr().expect("有 [tinyasr] 段");
        assert_eq!(t.model_path, "C:/models/tinyasr/zh.tzf");
        assert_eq!(t.lang, "zh-Hans");
        assert!(t.para_path.is_none());
    }

    #[test]
    fn missing_section_is_reported() {
        let cfg = Config {
            asr: AsrSection {
                backend: "tinyasr".into(),
                base_url: String::new(),
                api_key: String::new(),
                model: String::new(),
            },
            tinyasr: None,
            llm: llm_section(),
        };
        let errs = cfg.validate();
        assert!(errs.iter().any(|e| e.contains("[tinyasr]")), "{errs:?}");
    }
}
