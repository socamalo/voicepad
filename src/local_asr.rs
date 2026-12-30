//! 本机识别：tinyasr 的流式 Session。
//!
//! 音频按 10ms 帧喂进来（tinyasr 内部按 40ms 帧处理并在每次变化时给出事件），
//! `partial()` 返回这一段的实时全文，`finish()` 在段尾定稿并清空准备下一段。
//!
//! tinyasr 的 Session 借用了 [`tinyasr::Models`]，这里把模型加载一次后放进全局
//! 静态变量，整个进程只加载一份权重。

use std::sync::OnceLock;

use anyhow::{Result, anyhow};
use tinyasr::{Event, Models, Options, Session, Word};

use crate::config::TinyAsrConfig;

/// 权重加载一次后常驻；`None` 表示上次加载失败（下次调用会重试）。
static MODELS: OnceLock<&'static Models> = OnceLock::new();

fn load_models(cfg: &TinyAsrConfig) -> Result<&'static Models> {
    if let Some(m) = MODELS.get() {
        return Ok(m);
    }
    let mut models = Models::load_file(&cfg.model_path, &cfg.vad_path)
        .map_err(|e| anyhow!("tinyasr 加载模型失败（{}）：{e}", cfg.model_path))?;
    models.set_threads(cfg.num_threads.max(1));
    if let Some(para) = &cfg.para_path {
        models
            .set_para_file(Some(std::path::Path::new(para)))
            .map_err(|e| anyhow!("tinyasr 加载段落模型失败（{para}）：{e}"))?;
    }
    let leaked: &'static Models = Box::leak(Box::new(models));
    let _ = MODELS.set(leaked);
    Ok(*MODELS.get().unwrap_or(&leaked))
}

/// 往已有文本后面追加一串词：`join = true` 的词直接贴在前一个词后面（中文按字、标点），
/// 其余词之间留一个空格（英文）。
fn append_words(mut base: String, words: &[Word]) -> String {
    for w in words {
        if w.join || base.is_empty() {
            base.push_str(&w.text);
        } else {
            base.push(' ');
            base.push_str(&w.text);
        }
    }
    base
}

/// 实时听写用低 CPU 档：句中刷新走贪心解码、频率减半，句尾与 finish 仍用 beam 4。
/// 实测 i7-1165G7（4 线程）18.8 秒音频实时率约 0.33，默认档是 0.61。
fn live_options() -> Options {
    Options {
        low_cpu: true,
        ..Options::default()
    }
}

pub struct LocalAsr {
    session: Session<'static>,
    /// 当前这一段定稿（已 commit）的文本。
    committed: String,
    /// 当前这一段的整段实时文本（定稿 + 未定稿）。
    current: String,
}

impl LocalAsr {
    pub fn new(cfg: &TinyAsrConfig) -> Result<Self> {
        let models = load_models(cfg)?;
        let session = Session::new(models, &cfg.lang, live_options())
            .map_err(|e| anyhow!("tinyasr 创建识别会话失败：{e}"))?;
        Ok(Self {
            session,
            committed: String::new(),
            current: String::new(),
        })
    }

    /// 喂一帧 16 kHz 单声道采样。
    pub fn accept(&mut self, samples: &[f32]) {
        let events = self.session.push(samples);
        self.apply(events);
    }

    /// 当前这一段的整段假设。
    pub fn partial(&self) -> String {
        self.current.clone()
    }

    /// 这一段说完了：取最终文本，然后清空准备下一段。
    pub fn finish(&mut self) -> String {
        let events = self.session.finish();
        self.apply(events);
        let text = self.current.trim().to_owned();
        self.reset();
        text
    }

    /// 整段音频喂完（文件转写）：取最终文本并清空。
    pub fn finish_audio(&mut self) -> String {
        self.finish()
    }

    pub fn reset(&mut self) {
        // Session 不可清空复用，直接新建一个。
        let models = *MODELS.get().expect("LocalAsr 构造时已加载模型");
        let lang = self.session.lang().to_owned();
        if let Ok(session) = Session::new(models, &lang, live_options()) {
            self.session = session;
        }
        self.committed.clear();
        self.current.clear();
    }

    fn apply(&mut self, events: Vec<Event>) {
        for ev in events {
            match ev {
                Event::Commit(words) => {
                    self.committed = append_words(std::mem::take(&mut self.committed), &words);
                    self.current = self.committed.clone();
                }
                Event::Replace(words) => {
                    self.committed = append_words(String::new(), &words);
                    self.current = self.committed.clone();
                }
                Event::Partial { open, tail } => {
                    let s = append_words(self.committed.clone(), &open);
                    self.current = append_words(s, &tail);
                }
                Event::Eou { .. } => {}
            }
        }
    }
}
