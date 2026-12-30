//! 主界面：顶栏、编辑器、状态栏，以及和后台管线的对接。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// 有改动时最多隔这么久就落盘一次。
const AUTOSAVE_EVERY: Duration = Duration::from_secs(1);

use crossbeam_channel::{Receiver, Sender};
use egui::text::{LayoutJob, TextFormat};
use egui::widgets::text_edit::{TextBuffer, TextEditState};
use egui::{Color32, FontId};
use tokio::sync::mpsc::UnboundedSender;

use crate::audio::capture::{self, AudioSession};
use crate::config;
use crate::config::{Backend, Resolved, Settings, TinyAsrConfig};
use crate::defaults::*;
use crate::editor::{Document, MarkKind};
use crate::logging;
use crate::pipeline::{self, AsrJob, LlmJob, UiEvent};

#[derive(Default)]
struct LayoutCache {
    key: Option<(u64, u32, u32, u64)>,
    galley: Option<Arc<egui::Galley>>,
}

#[derive(Default)]
struct Find {
    open: bool,
    replace: bool,
    query: String,
    replacement: String,
}

struct Pending {
    seg: u64,
    raw: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Encoding {
    Utf8,
    Utf8Bom,
    Gbk,
}

pub struct VoiceApp {
    settings: Settings,
    settings_path: PathBuf,
    autosave_path: PathBuf,
    session_path: PathBuf,
    last_autosave: Instant,
    backend: Backend,
    tinyasr: Option<TinyAsrConfig>,

    doc: Document,
    file: Option<PathBuf>,
    encoding: Encoding,
    newline: &'static str,
    dirty: bool,

    font_size: f32,
    layout: LayoutCache,
    editor_id: egui::Id,
    rows: usize,
    follow: bool,
    highlight: bool,
    cursor: (usize, usize),

    asr_tx: UnboundedSender<AsrJob>,
    llm_tx: UnboundedSender<LlmJob>,
    ui_tx: Sender<UiEvent>,
    ui_rx: Receiver<UiEvent>,
    ctx: egui::Context,

    revision_queue: VecDeque<Pending>,
    revision_busy: bool,

    audio: Option<AudioSession>,
    silence_ms: Arc<AtomicU32>,
    devices: Vec<String>,
    device: Option<String>,
    muted: bool,

    status: String,
    error: String,
    latency_asr: Option<u64>,
    latency_llm: Option<u64>,

    max_seg: u64,
    min_seg: u64,

    find: Find,
    close_confirm: bool,
}

impl VoiceApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        cfg: Resolved,
        config_path: PathBuf,
        handle: tokio::runtime::Handle,
    ) -> Self {
        install_fonts(&cc.egui_ctx);
        cc.egui_ctx.set_visuals(egui::Visuals::light());

        let settings_path = config::settings_path(&config_path);
        let settings = config::load_settings(&settings_path);
        let dir = config_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let autosave_path = dir.join("autosave.txt");
        let session_path = dir.join("session.json");

        let (ui_tx, ui_rx) = crossbeam_channel::unbounded();
        let (asr_tx, asr_rx) = tokio::sync::mpsc::unbounded_channel();
        let (llm_tx, llm_rx) = tokio::sync::mpsc::unbounded_channel();

        pipeline::spawn_llm(
            &handle,
            cfg.llm.clone(),
            cfg.system_prompt_extra.clone(),
            cfg.reasoning_effort.clone(),
            cfg.thinking.clone(),
            cfg.compact,
            ui_tx.clone(),
            llm_rx,
            cc.egui_ctx.clone(),
        );
        if cfg.backend == Backend::Minimax {
            pipeline::spawn_asr(
                &handle,
                cfg.asr.clone(),
                ui_tx.clone(),
                asr_rx,
                cc.egui_ctx.clone(),
            );
        }

        let devices = capture::list_devices();
        let device = capture::default_device_name().or_else(|| devices.first().cloned());
        let silence_ms = Arc::new(AtomicU32::new((settings.silence_commit_s * 1000.0) as u32));
        logging::info(format!(
            "配置：识别 {:?}{}，修订 {} {}",
            cfg.backend,
            cfg.tinyasr
                .as_ref()
                .map(|s| format!(" / {}（{}，{} 线程）", s.model_label, s.lang, s.num_threads))
                .unwrap_or_default(),
            cfg.llm.url,
            cfg.llm.model
        ));
        logging::info(format!("输入设备 {} 个，当前 {:?}", devices.len(), device));

        let mut app = Self {
            settings,
            settings_path,
            autosave_path,
            session_path,
            last_autosave: Instant::now(),
            backend: cfg.backend,
            tinyasr: cfg.tinyasr.clone(),
            doc: Document::new(),
            file: None,
            encoding: Encoding::Utf8,
            newline: "\n",
            dirty: false,
            font_size: 17.0,
            layout: LayoutCache::default(),
            editor_id: egui::Id::unique("voicepad-editor"),
            rows: 1,
            follow: true,
            highlight: true,
            cursor: (1, 1),
            asr_tx,
            llm_tx,
            ui_tx,
            ui_rx,
            ctx: cc.egui_ctx.clone(),
            revision_queue: VecDeque::new(),
            revision_busy: false,
            audio: None,
            silence_ms,
            devices,
            device,
            muted: true,
            status: "已静音".to_owned(),
            error: String::new(),
            latency_asr: None,
            latency_llm: None,
            max_seg: 0,
            min_seg: 0,
            find: Find::default(),
            close_confirm: false,
        };
        app.resume_audio();
        let restored = app.restore_session();
        app.ensure_file();
        if restored {
            app.status = "已恢复上次的内容".to_owned();
        }
        app.spawn_demo();
        app
    }

    // ── 自动保存 ────────────────────────────────────────────

    /// 新文档默认放这里：系统「文档」目录下的 voicepad 文件夹。
    fn default_dir() -> PathBuf {
        let base = dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("voicepad")
    }

    /// 在目录里找一个没用过的文件名：`2026-12-10 1031.md`，重名加序号。
    fn new_path(dir: &Path) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let stamp = chrono::Local::now().format("%Y-%m-%d %H%M").to_string();
        let mut path = dir.join(format!("{stamp}.md"));
        let mut n = 2;
        while path.exists() {
            path = dir.join(format!("{stamp}-{n}.md"));
            n += 1;
        }
        Ok(path)
    }

    /// 保证任何时候都有一个本地文件：启动时没有文件就新建一个，并立刻把正文写进去。
    fn ensure_file(&mut self) {
        self.ensure_file_in(Self::default_dir());
    }

    fn ensure_file_in(&mut self, dir: PathBuf) {
        if self.file.is_some() {
            return;
        }
        match Self::new_path(&dir) {
            Ok(path) => {
                self.file = Some(path.clone());
                self.dirty = true;
                // 走一遍自动保存：正文写进新文件，同时记下文件名，下次启动还能找回。
                self.autosave();
                if self.dirty {
                    self.error = format!("新建文件失败：无法写入 {}", path.display());
                } else {
                    self.status = format!("新文件：{}", path.display());
                }
            }
            Err(e) => {
                self.error = format!("新建文件失败：{e}；内容仍在自动保存里");
            }
        }
    }

    /// 启动时恢复上次没来得及保存的内容。返回是否真的恢复了文字。
    fn restore_session(&mut self) -> bool {
        let Ok(text) = std::fs::read_to_string(&self.autosave_path) else {
            return false;
        };
        if text.trim().is_empty() {
            self.discard_autosave();
            return false;
        }

        self.doc.text = text;
        self.doc.seg = None;
        self.layout = LayoutCache::default();

        if let Ok(raw) = std::fs::read_to_string(&self.session_path) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(path) = value.get("file").and_then(|f| f.as_str()) {
                    self.file = Some(PathBuf::from(path));
                }
                self.encoding = match value.get("encoding").and_then(|e| e.as_str()) {
                    Some("utf8bom") => Encoding::Utf8Bom,
                    Some("gbk") => Encoding::Gbk,
                    _ => Encoding::Utf8,
                };
                self.newline = if value.get("newline").and_then(|n| n.as_str()) == Some("crlf") {
                    "\r\n"
                } else {
                    "\n"
                };
            }
        }

        self.dirty = true;
        true
    }

    /// 有改动就写一次：绑定了文件就直接写进文件，同时留一份自动保存。
    fn autosave(&mut self) {
        let _ = std::fs::write(&self.autosave_path, &self.doc.text);

        let session = serde_json::json!({
            "file": self.file.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "encoding": match self.encoding {
                Encoding::Utf8 => "utf8",
                Encoding::Utf8Bom => "utf8bom",
                Encoding::Gbk => "gbk",
            },
            "newline": if self.newline == "\r\n" { "crlf" } else { "lf" },
        });
        let _ = std::fs::write(&self.session_path, session.to_string());

        if let Some(path) = self.file.clone() {
            match self.write_file(&path) {
                Ok(()) => self.dirty = false,
                Err(e) => logging::warn(format!("自动保存失败 {}：{e}", path.display())),
            }
        }
        self.last_autosave = Instant::now();
    }

    fn discard_autosave(&mut self) {
        let _ = std::fs::remove_file(&self.autosave_path);
        let _ = std::fs::remove_file(&self.session_path);
    }

    fn write_file(&self, path: &std::path::Path) -> std::io::Result<()> {
        let text = if self.newline == "\r\n" {
            self.doc.text.replace('\n', "\r\n")
        } else {
            self.doc.text.clone()
        };
        let bytes = match self.encoding {
            Encoding::Utf8 => text.into_bytes(),
            Encoding::Utf8Bom => {
                let mut b = vec![0xEF, 0xBB, 0xBF];
                b.extend(text.into_bytes());
                b
            }
            Encoding::Gbk => {
                let (b, _, _) = encoding_rs::GBK.encode(&text);
                b.into_owned()
            }
        };
        write_atomic(path, &bytes)
    }

    /// 仅用于开发调试：VOICEPAD_DEMO=1 时模拟一段语音与修订，方便在没有麦克风的机器上看界面。
    fn spawn_demo(&self) {
        if std::env::var("VOICEPAD_DEMO").is_err() {
            return;
        }
        let tx = self.ui_tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let seg = 9001;
            let raw = "中午吃饭就是把合理，八是数字的八，合是合作的何，里是公里的里。";
            let _ = tx.send(UiEvent::Started { seg });
            for ch in raw.chars() {
                let _ = tx.send(UiEvent::AsrAppend {
                    seg,
                    text: ch.to_string(),
                });
                ctx.request_repaint();
                std::thread::sleep(std::time::Duration::from_millis(70));
            }
            std::thread::sleep(std::time::Duration::from_millis(600));
            let target = "中午吃饭就是八合里。";
            let mut acc = String::new();
            for ch in target.chars() {
                acc.push(ch);
                let _ = tx.send(UiEvent::RevisionTarget {
                    seg,
                    target: acc.clone(),
                });
                ctx.request_repaint();
                std::thread::sleep(std::time::Duration::from_millis(110));
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
            let _ = tx.send(UiEvent::RevisionDone {
                seg,
                prev_new: String::new(),
                prev_snapshot: String::new(),
                cur: target.to_owned(),
                truncated: false,
            });
            ctx.request_repaint();
        });
    }

    // ── 麦克风 ──────────────────────────────────────────────

    fn resume_audio(&mut self) {
        if self.audio.is_some() {
            return;
        }
        let sink = capture::Sink {
            asr_tx: self.asr_tx.clone(),
            ui_tx: self.ui_tx.clone(),
            ctx: self.ctx.clone(),
        };
        let local = if self.backend == Backend::TinyAsr {
            self.tinyasr.clone()
        } else {
            None
        };
        match capture::start(
            self.device.as_deref(),
            self.silence_ms.clone(),
            sink,
            local,
        ) {
            Ok(session) => {
                self.audio = Some(session);
                self.muted = false;
                self.status = "监听中".to_owned();
                self.error.clear();
                logging::info(format!(
                    "麦克风启动：{}",
                    self.device.as_deref().unwrap_or("默认")
                ));
            }
            Err(e) => {
                self.muted = true;
                self.status = "已静音".to_owned();
                self.error = format!("麦克风启动失败：{e:#}");
                logging::error(format!("麦克风启动失败：{e:#}"));
            }
        }
        self.ctx.request_repaint();
    }

    fn stop_audio(&mut self) {
        if let Some(session) = self.audio.take() {
            session.stop();
        }
        self.autosave();
        self.muted = true;
        self.status = "已静音".to_owned();
        self.ctx.request_repaint();
    }

    fn toggle_mute(&mut self) {
        if self.muted {
            self.resume_audio();
        } else {
            self.stop_audio();
        }
    }

    // ── 事件 ────────────────────────────────────────────────

    fn drain_events(&mut self) {
        while let Ok(ev) = self.ui_rx.try_recv() {
            self.apply(ev);
        }
    }

    fn apply(&mut self, ev: UiEvent) {
        match ev {
            UiEvent::Started { seg } => {
                logging::info(format!("开段 {seg}"));
                self.max_seg = self.max_seg.max(seg);
                if seg >= self.min_seg {
                    self.status = "识别中".to_owned();
                }
            }
            UiEvent::AsrAppend { seg, text } => {
                self.max_seg = self.max_seg.max(seg);
                if seg < self.min_seg {
                    return;
                }
                let range = self.cursor_range();
                let follow = self.follow_cursor(range);
                let cursor = self.cursor_char();
                let (changed, new_cursor) = self.doc.asr_append(seg, &text, cursor, follow);
                if changed {
                    if follow {
                        self.set_cursor(new_cursor);
                    }
                    self.dirty = true;
                    self.status = "识别中".to_owned();
                }
            }
            UiEvent::AsrReplace { seg, text } => {
                self.max_seg = self.max_seg.max(seg);
                if seg < self.min_seg {
                    return;
                }
                let range = self.cursor_range();
                let follow = self.follow_cursor(range);
                let cursor = self.cursor_char();
                let (changed, new_cursor) = self.doc.set_segment_text(seg, &text, cursor, follow);
                if changed {
                    if follow {
                        self.set_cursor(new_cursor);
                    }
                    self.dirty = true;
                    self.status = "识别中".to_owned();
                }
            }
            UiEvent::SegmentFinal { seg, raw } => {
                self.max_seg = self.max_seg.max(seg);
                if seg < self.min_seg {
                    return;
                }
                if raw.trim().is_empty() {
                    self.doc.settle();
                    self.status = "监听中".to_owned();
                    return;
                }
                self.doc.begin_revision(seg, &raw);
                logging::info(format!(
                    "段 {seg} 定稿，{} 字，送去修订",
                    raw.chars().count()
                ));
                self.revision_queue.push_back(Pending { seg, raw });
                self.status = "修订中".to_owned();
                // 说个不停时修订会积压，积压就等于越来越慢；排队太长就丢掉最老的，
                // 那些段落保留识别原文，用户可以再手动改。
                while self.revision_queue.len() > 3 {
                    if let Some(old) = self.revision_queue.pop_front() {
                        logging::warn(format!("修订积压，跳过段 {}", old.seg));
                    }
                }
                self.pump_revision();
            }
            UiEvent::RevisionTarget { seg, target } => {
                if seg >= self.min_seg {
                    self.doc.set_target(seg, &target);
                }
            }
            UiEvent::RevisionDone {
                seg,
                prev_new,
                prev_snapshot,
                cur,
                truncated,
            } => {
                if seg >= self.min_seg {
                    let before = self.doc.text.clone();
                    if !prev_snapshot.trim().is_empty() && prev_new != prev_snapshot {
                        let _ = self.doc.replace_prev_paragraph(&prev_snapshot, &prev_new);
                    }
                    let range = self.cursor_range();
                    let follow = self.follow_cursor(range);
                    let cursor = self.cursor_char();
                    let (_, new_cursor) = self.doc.finish(seg, &cur, cursor, follow);
                    if follow {
                        self.set_cursor(new_cursor);
                    }
                    self.push_undo_snapshot(&before);
                    self.dirty = true;
                    self.autosave();
                    self.status = "监听中".to_owned();
                    logging::info(format!(
                        "段 {seg} 修订完成：{} 字，截断={truncated}",
                        cur.chars().count()
                    ));
                    if truncated {
                        self.error = "修订未完成，已保留原文".to_owned();
                        logging::warn(format!("段 {seg} 修订被截断，保留原文"));
                    }
                }
                self.revision_busy = false;
                self.pump_revision();
            }
            UiEvent::FirstTokenAsr { ms } => self.latency_asr = Some(ms),
            UiEvent::FirstTokenLlm { ms } => self.latency_llm = Some(ms),
            UiEvent::Error { msg } => {
                logging::error(format!("管线错误：{msg}"));
                // 限流是瞬时的，放状态栏提示，不当作致命错误。
                if msg.contains("限流") {
                    self.status = msg;
                } else {
                    self.error = msg;
                }
            }
        }
        self.ctx.request_repaint();
    }

    fn pump_revision(&mut self) {
        if self.revision_busy {
            return;
        }
        let Some(pending) = self.revision_queue.pop_front() else {
            return;
        };

        let prev = self.doc.prev_paragraph();
        let prev_for_request = if prev.chars().count() > PREV_MAX_CHARS {
            String::new()
        } else {
            prev
        };

        let head: Vec<char> = self.doc.head_text().chars().collect();
        let cut = head
            .len()
            .saturating_sub(prev_for_request.chars().count());
        let take_from = cut.saturating_sub(CONTEXT_CHARS);
        let context: String = head[take_from..cut.min(head.len())].iter().collect();

        let job = LlmJob {
            seg: pending.seg,
            // 用正文里此刻的文字（可能被用户改过），而不是当时识别出的原文。
            raw: self.doc.segment_text().unwrap_or(pending.raw),
            context,
            prev: prev_for_request,
        };
        if self.llm_tx.send(job).is_ok() {
            self.revision_busy = true;
        }
    }

    fn drop_pending(&mut self) {
        self.doc.settle();
        self.revision_queue.clear();
        self.min_seg = self.max_seg + 1;
    }

    // ── 文件 ────────────────────────────────────────────────

    fn settle_blocks(&mut self) {
        if self.doc.seg.is_none() {
            return;
        }
        let before = self.doc.text.clone();
        self.doc.settle();
        self.push_undo_snapshot(&before);
    }

    /// 语音写入正文是一次程序化改动，egui 只在获得焦点时记录撤销点，
    /// 所以这里手动把改动前的文本压进撤销栈。
    fn push_undo_snapshot(&mut self, before: &str) {
        let cursor = egui::text::CCursorRange::one(egui::text::CCursor::new(
            egui::text::CharIndex(before.chars().count()),
        ));
        let mut state = TextEditState::load(&self.ctx, self.editor_id).unwrap_or_default();
        let mut undoer = state.undoer();
        undoer.add_undo(&(cursor, before.to_owned()));
        state.set_undoer(undoer);
        state.store(&self.ctx, self.editor_id);
    }

    fn reset_undo(&mut self) {
        let mut state = TextEditState::load(&self.ctx, self.editor_id).unwrap_or_default();
        state.clear_undoer();
        state.store(&self.ctx, self.editor_id);
    }

    fn new_doc(&mut self) {
        self.settle_blocks();
        // 已经是空文档且文件也在，就不必再新建一个空文件堆在「文档」里。
        if self.doc.text.trim().is_empty() && self.file.is_some() {
            self.status = if self.muted { "已静音" } else { "监听中" }.to_owned();
            return;
        }
        let dir = self
            .file
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(Self::default_dir);
        self.doc = Document::new();
        self.file = None;
        self.dirty = false;
        self.layout = LayoutCache::default();
        self.drop_pending();
        self.reset_undo();
        self.discard_autosave();
        self.ensure_file_in(dir);
        if self.error.is_empty() {
            self.status = if self.muted { "已静音" } else { "监听中" }.to_owned();
        }
    }

    fn open_dialog(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("文本", &["txt", "md"])
            .pick_file()
        else {
            return;
        };
        match load_file(&path) {
            Ok((text, enc, newline)) => {
                self.settle_blocks();
                self.doc = Document::new();
                self.doc.text = text;
                self.file = Some(path.clone());
                self.encoding = enc;
                self.newline = newline;
                self.dirty = false;
                self.layout = LayoutCache::default();
                self.drop_pending();
                self.reset_undo();
                self.discard_autosave();
                self.error.clear();
                if let Ok(meta) = std::fs::metadata(&path) {
                    if meta.len() > WARN_FILE_BYTES {
                        self.error = "文档较大，编辑可能变慢".to_owned();
                    }
                }
            }
            Err(e) => self.error = format!("打开失败：{e}"),
        }
    }

    fn save(&mut self, save_as: bool) -> bool {
        let path = match (save_as, &self.file) {
            (false, Some(p)) => p.clone(),
            _ => match rfd::FileDialog::new()
                .add_filter("文本", &["txt", "md"])
                .save_file()
            {
                Some(p) => p,
                None => return false,
            },
        };

        self.settle_blocks();
        match self.write_file(&path) {
            Ok(()) => {
                self.file = Some(path);
                self.dirty = false;
                self.discard_autosave();
                true
            }
            Err(e) => {
                self.error = format!("保存失败：{e}");
                false
            }
        }
    }

    // ── 撤销 / 查找 ─────────────────────────────────────────

    fn undo(&mut self) {
        let mut state = TextEditState::load(&self.ctx, self.editor_id).unwrap_or_default();
        let text = self.doc.text.clone();
        let cursor = state
            .cursor
            .char_range()
            .unwrap_or_else(|| egui::text::CCursorRange::one(egui::text::CCursor::new(egui::text::CharIndex(0))));
        let mut undoer = state.undoer();
        if let Some((range, prev)) = undoer.undo(&(cursor, text)) {
            self.doc.text = prev.clone();
            self.doc.settle();
            state.cursor.set_char_range(Some(range.clone()));
            state.set_undoer(undoer);
            state.store(&self.ctx, self.editor_id);
            self.dirty = true;
        }
    }

    fn redo(&mut self) {
        let mut state = TextEditState::load(&self.ctx, self.editor_id).unwrap_or_default();
        let text = self.doc.text.clone();
        let cursor = state
            .cursor
            .char_range()
            .unwrap_or_else(|| egui::text::CCursorRange::one(egui::text::CCursor::new(egui::text::CharIndex(0))));
        let mut undoer = state.undoer();
        if let Some((range, next)) = undoer.redo(&(cursor, text)) {
            self.doc.text = next.clone();
            self.doc.settle();
            state.cursor.set_char_range(Some(range.clone()));
            state.set_undoer(undoer);
            state.store(&self.ctx, self.editor_id);
            self.dirty = true;
        }
    }

    fn cursor_range(&self) -> Option<egui::text::CCursorRange> {
        TextEditState::load(&self.ctx, self.editor_id).and_then(|s| s.cursor.char_range())
    }

    /// 光标在文末且没有选区时，才让流式文字把光标带着走。
    fn follow_cursor(&self, range: Option<egui::text::CCursorRange>) -> bool {
        match range {
            Some(r) => {
                r.primary.index == r.secondary.index
                    && r.primary.index.0 >= self.doc.text.chars().count()
            }
            None => true,
        }
    }

    fn cursor_char(&self) -> usize {
        self.cursor_range()
            .map(|r| r.primary.index.0)
            .unwrap_or_else(|| self.doc.text.chars().count())
    }

    fn set_cursor(&mut self, pos: usize) {
        let mut state = TextEditState::load(&self.ctx, self.editor_id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(egui::text::CharIndex(pos)),
            )));
        state.store(&self.ctx, self.editor_id);
    }

    fn select_range(&mut self, start: usize, end: usize) {        let mut state = TextEditState::load(&self.ctx, self.editor_id).unwrap_or_default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(egui::text::CharIndex(start)),
            egui::text::CCursor::new(egui::text::CharIndex(end)),
        )));
        state.store(&self.ctx, self.editor_id);
        self.ctx.memory_mut(|m| m.request_focus(self.editor_id));
    }

    fn find_next(&mut self, forward: bool) {
        let needle: Vec<char> = self.find.query.chars().collect();
        if needle.is_empty() {
            return;
        }
        let hay: Vec<char> = self.doc.text.chars().collect();
        if hay.len() < needle.len() {
            return;
        }
        let from = TextEditState::load(&self.ctx, self.editor_id)
            .and_then(|s| s.cursor.char_range())
            .map(|r| r.primary.index.0)
            .unwrap_or(0);

        let last = hay.len() - needle.len();
        let found = if forward {
            (from.min(last + 1)..=last).find(|&i| hay[i..i + needle.len()] == needle[..])
        } else {
            let start = from.saturating_sub(needle.len()).min(last);
            (0..=start)
                .rev()
                .find(|&i| hay[i..i + needle.len()] == needle[..])
        };

        if let Some(i) = found {
            self.select_range(i, i + needle.len());
        } else {
            self.status = "没有找到".to_owned();
        }
    }

    fn replace_all(&mut self) {
        let q = self.find.query.clone();
        if q.is_empty() {
            return;
        }
        let r = self.find.replacement.clone();
        self.doc.text = self.doc.text.replace(&q, &r);
        self.dirty = true;
    }

    // ── 界面 ────────────────────────────────────────────────

    fn menu(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("文件", |ui| {
                if ui.button("新建    Ctrl+N").clicked() {
                    self.new_doc();
                    ui.close();
                }
                if ui.button("打开…   Ctrl+O").clicked() {
                    self.open_dialog();
                    ui.close();
                }
                if ui.button("保存    Ctrl+S").clicked() {
                    self.save(false);
                    ui.close();
                }
                if ui.button("另存为… Ctrl+Shift+S").clicked() {
                    self.save(true);
                    ui.close();
                }
                ui.separator();
                if ui.button("退出    Ctrl+Q").clicked() {
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("编辑", |ui| {
                if ui.button("撤销    Ctrl+Z").clicked() {
                    self.undo();
                    ui.close();
                }
                if ui.button("重做    Ctrl+Y").clicked() {
                    self.redo();
                    ui.close();
                }
                if ui.button("查找…   Ctrl+F").clicked() {
                    self.find.open = true;
                    self.find.replace = false;
                    ui.close();
                }
                if ui.button("替换…   Ctrl+H").clicked() {
                    self.find.open = true;
                    self.find.replace = true;
                    ui.close();
                }
            });
            ui.menu_button("视图", |ui| {
                if ui.button("放大    Ctrl+=").clicked() {
                    self.font_size = (self.font_size + 1.0).min(40.0);
                }
                if ui.button("缩小    Ctrl+-").clicked() {
                    self.font_size = (self.font_size - 1.0).max(10.0);
                }
                if ui.button("重置字号").clicked() {
                    self.font_size = 17.0;
                }
                ui.separator();
                ui.checkbox(&mut self.follow, "跟随末尾");
                ui.checkbox(&mut self.highlight, "修订高亮");
                let mut dark = ui.visuals().dark_mode;
                if ui.checkbox(&mut dark, "深色主题").changed() {
                    ui.ctx().set_visuals(if dark {
                        egui::Visuals::dark()
                    } else {
                        egui::Visuals::light()
                    });
                    self.layout = LayoutCache::default();
                }            });
        });
    }

    fn voice_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (label, color) = if self.muted {
                ("● 已静音", Color32::from_rgb(140, 140, 140))
            } else {
                ("● 监听中", Color32::from_rgb(205, 40, 40))
            };
            let button = egui::Button::new(
                egui::RichText::new(label).color(Color32::WHITE).strong(),
            )
            .fill(color)
            .min_size(egui::vec2(96.0, 22.0));

            if ui
                .add(button)
                .on_hover_text("点击切换静音")
                .clicked()
            {
                self.toggle_mute();
            }

            egui::ComboBox::from_id_salt("mic")
                .selected_text(self.device.clone().unwrap_or_else(|| "默认麦克风".to_owned()))
                .width(220.0)
                .show_ui(ui, |ui| {
                    let devices = self.devices.clone();
                    for name in devices {
                        let selected = self.device.as_deref() == Some(name.as_str());
                        if ui.selectable_label(selected, &name).clicked() && !selected {
                            self.device = Some(name);
                            let was_muted = self.muted;
                            self.stop_audio();
                            if !was_muted {
                                self.resume_audio();
                            }
                        }
                    }
                });

            let mut seconds = self.settings.silence_commit_s;
            let resp = ui.add(
                egui::Slider::new(&mut seconds, SILENCE_MIN_S..=SILENCE_MAX_S)
                    .suffix(" 秒")
                    .text("停顿"),
            );
            if resp.changed() {
                self.settings.silence_commit_s = seconds;
                self.silence_ms
                    .store((seconds * 1000.0) as u32, Ordering::Relaxed);
            }
            if resp.drag_stopped() {
                config::save_settings(&self.settings_path, &self.settings);
            }
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("新建").clicked() {
                self.new_doc();
            }
            if ui.button("打开").clicked() {
                self.open_dialog();
            }
            if ui.button("保存").clicked() {
                self.save(false);
            }
            if ui.button("另存为").clicked() {
                self.save(true);
            }
            ui.separator();
            if ui.button("撤销").clicked() {
                self.undo();
            }
            if ui.button("重做").clicked() {
                self.redo();
            }
            ui.separator();
            if ui.button("查找").clicked() {
                self.find.open = true;
                self.find.replace = false;
            }
            if ui.button("替换").clicked() {
                self.find.open = true;
                self.find.replace = true;
            }
            if ui.button("复制全文").clicked() {
                ui.ctx().copy_text(self.doc.text.clone());
            }
            ui.separator();
            let name = self
                .file
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "未命名".to_owned());
            let marker = if self.dirty { " ●" } else { "" };
            ui.label(format!("{name}{marker}"));
        });
    }

    fn find_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("查找");
            ui.add(egui::TextEdit::singleline(&mut self.find.query).desired_width(150.0));
            if ui.button("下一个").clicked() {
                self.find_next(true);
            }
            if ui.button("上一个").clicked() {
                self.find_next(false);
            }
            if self.find.replace {
                ui.label("替换为");
                ui.add(egui::TextEdit::singleline(&mut self.find.replacement).desired_width(150.0));
                if ui.button("全部替换").clicked() {
                    self.replace_all();
                }
            }
            if ui.button("关闭").clicked() {
                self.find.open = false;
            }
        });
        ui.separator();
    }

    fn editor(&mut self, ui: &mut egui::Ui) {
        let font_size = self.font_size;
        let font_id = FontId::proportional(font_size);
        let color = ui.visuals().text_color();
        let row_h = ui.ctx().fonts_mut(|f| f.row_height(&font_id)).max(8.0);
        let viewport_rows = (ui.available_height() / row_h).floor().max(1.0) as usize;
        let now = ui.input(|i| i.time);

        // 正在修订的那一段里，刚改动过的字给一层淡出底色。
        // 大文档不做这个动画：每 60ms 重排一次整篇文字会把界面拖死。
        let mut ranges: Vec<(usize, usize, f64)> = Vec::new();
        if self.highlight && self.doc.text.len() < 60_000 {
            if let Some(seg) = &self.doc.seg {
                let offset = self.doc.text.get(..seg.start).map(|h| h.chars().count()).unwrap_or(0);
                for c in &seg.changes {
                    ranges.push((offset + c.start, offset + c.end, c.at));
                }
            }
        }
        let fading = !ranges.is_empty();
        let fade_bucket = (now / 0.06) as u64;

        // 来历底色：模型改过的字淡蓝，人事后改过的字淡黄。
        let marks = self.doc.mark_ranges();
        let mark_sig = marks.iter().fold(0u64, |acc, (s, e, kind)| {
            acc.wrapping_mul(31)
                .wrapping_add(*s as u64 * 7 + *e as u64 * 13 + *kind as u64)
        });
        let cache = &mut self.layout;

        let mut layouter = |ui: &egui::Ui, buffer: &dyn TextBuffer, wrap: f32| -> Arc<egui::Galley> {
            let body = buffer.as_str();
            let key = (
                fnv(body.as_bytes()),
                wrap.to_bits(),
                font_size.to_bits(),
                if fading { fade_bucket } else { 0 } ^ mark_sig.rotate_left(17),
            );
            if cache.key == Some(key) {
                if let Some(g) = &cache.galley {
                    return g.clone();
                }
            }

            let mut job = LayoutJob::default();
            job.wrap.max_width = wrap;

            if ranges.is_empty() && marks.is_empty() {
                job.append(
                    body,
                    0.0,
                    TextFormat {
                        font_id: font_id.clone(),
                        color,
                        ..Default::default()
                    },
                );
            } else {
                let mut run = String::new();
                let mut run_bg: Option<Color32> = None;
                for (i, ch) in body.chars().enumerate() {
                    let bg = change_color(&ranges, i, now).or_else(|| mark_color(&marks, i));
                    if bg != run_bg {
                        if !run.is_empty() {
                            job.append(
                                &run,
                                0.0,
                                TextFormat {
                                    font_id: font_id.clone(),
                                    color,
                                    background: run_bg.unwrap_or(Color32::TRANSPARENT),
                                    ..Default::default()
                                },
                            );
                            run.clear();
                        }
                        run_bg = bg;
                    }
                    run.push(ch);
                }
                if !run.is_empty() {
                    job.append(
                        &run,
                        0.0,
                        TextFormat {
                            font_id: font_id.clone(),
                            color,
                            background: run_bg.unwrap_or(Color32::TRANSPARENT),
                            ..Default::default()
                        },
                    );
                }
            }

            let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
            cache.key = Some(key);
            cache.galley = Some(galley.clone());
            galley
        };

        let text_len_before = self.doc.text.len();
        let chars_before = self.doc.char_count();
        let seg_start_chars = self
            .doc
            .seg
            .as_ref()
            .and_then(|s| self.doc.text.get(..s.start))
            .map(|h| h.chars().count());
        // 改之前的选区：用来精确算出这次人工编辑替换了哪一段。
        let old_selection = egui::TextEdit::load_state(ui.ctx(), self.editor_id)
            .and_then(|state| state.cursor.char_range())
            .map(|r| {
                let a = r.primary.index.0;
                let b = r.secondary.index.0;
                (a.min(b), a.max(b))
            })
            .filter(|(_, hi)| *hi <= chars_before);

        let output = egui::TextEdit::multiline(&mut self.doc.text)
            .id(self.editor_id)
            .frame(egui::Frame::NONE)
            .desired_width(f32::INFINITY)
            .desired_rows(self.rows.max(viewport_rows))
            .font(FontId::proportional(font_size))
            .layouter(&mut layouter)
            .show(ui);

        let edited = output.response.response.changed();
        if edited {
            self.dirty = true;
        }
        self.rows = output.galley.rows.len().max(1);

        let idx = output
            .cursor_range
            .map(|r| r.primary.index.0)
            .or_else(|| {
                output
                    .state
                    .cursor
                    .char_range()
                    .map(|r| r.primary.index.0)
            })
            .unwrap_or(0);
        if edited {
            self.after_user_edit(
                idx,
                text_len_before,
                chars_before,
                seg_start_chars,
                old_selection,
            );
        }
        self.cursor = line_col(&self.doc.text, idx);
    }

    /// 用户手动改正文。段前插入就把段起点跟着挪，流式还能继续；改到段内就这一段交还用户，
    /// 停止流式覆盖和修订，避免把用户改的字又改回去，也避免段起点落到半个汉字中间。
    fn after_user_edit(
        &mut self,
        cursor_chars: usize,
        before_len: usize,
        chars_before: usize,
        seg_start_chars: Option<usize>,
        old_selection: Option<(usize, usize)>,
    ) {
        // 不管有没有正在说的段，都先把这段改动记成「人改的」，界面上带底色。
        // 用改前选区精确算出替换区间，同长度替换（删几个打几个）也能正确上色。
        let delta_chars = self.doc.char_count() as isize - chars_before as isize;
        let selected = old_selection.map(|(lo, hi)| hi - lo).unwrap_or(0);
        let inserted_raw = delta_chars + selected as isize;
        let inserted = inserted_raw.max(0) as usize;
        let removed = (inserted as isize - delta_chars).max(0) as usize;
        let start = if inserted > 0 {
            cursor_chars.saturating_sub(inserted)
        } else {
            cursor_chars
        };
        if inserted > 0 || removed > 0 {
            self.doc.note_human_edit_range(start, removed, inserted);
        }

        let Some(start_chars) = seg_start_chars else {
            return;
        };
        let delta = self.doc.text.len() as isize - before_len as isize;
        if delta == 0 {
            return;
        }
        if cursor_chars <= start_chars {
            self.doc.shift_segment(delta);
            logging::info(format!(
                "手动编辑：段前改动 {delta:+} 字节，段起点后移，流式继续"
            ));
        } else {
            let start = self.doc.seg.as_ref().map(|s| s.start).unwrap_or(0);
            self.drop_pending();
            self.status = "这一段交给你编辑".to_owned();
            logging::info(format!(
                "手动编辑：段内改动 {delta:+} 字节（段起点 {start}），停止覆盖与修订"
            ));
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(format!(
                "行 {} · 列 {} · {} 字 · {} 段",
                self.cursor.0,
                self.cursor.1,
                self.doc.char_count(),
                self.doc.paragraph_count()
            ));
            ui.separator();
            let enc = match self.encoding {
                Encoding::Utf8 => "UTF-8",
                Encoding::Utf8Bom => "UTF-8 BOM",
                Encoding::Gbk => "GBK",
            };
            let nl = if self.newline == "\r\n" { "CRLF" } else { "LF" };
            ui.label(format!(
                "{enc} · {nl} · {}",
                if self.dirty { "未保存" } else { "已保存" }
            ));

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.error.is_empty() {
                    ui.colored_label(Color32::from_rgb(200, 60, 60), &self.error);
                }
                if let Some(ms) = self.latency_llm {
                    ui.label(format!("修订首字 {ms}ms"));
                }
                if let Some(ms) = self.latency_asr {
                    ui.label(format!("识别首字 {ms}ms"));
                }
                let color = match self.status.as_str() {
                    "监听中" => Color32::from_rgb(205, 40, 40),
                    "已静音" => Color32::from_rgb(140, 140, 140),
                    "识别中" => Color32::from_rgb(30, 110, 200),
                    "修订中" => Color32::from_rgb(200, 130, 20),
                    _ => ui.visuals().text_color(),
                };
                ui.colored_label(color, &self.status);
            });
        });
    }

    fn close_dialog(&mut self) {
        if !self.close_confirm {
            return;
        }
        let mut close = false;
        let ctx = self.ctx.clone();
        egui::Window::new("未保存的修改")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(&ctx, |ui| {
                ui.label("文档有未保存的修改。");
                ui.horizontal(|ui| {
                    if ui.button("保存并退出").clicked() {
                        if self.save(false) {
                            self.dirty = false;
                            close = true;
                        }
                    }
                    if ui.button("不保存退出").clicked() {
                        self.dirty = false;
                        self.discard_autosave();
                        close = true;
                    }
                    if ui.button("取消").clicked() {
                        self.close_confirm = false;
                    }
                });
            });
        if close {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn hotkeys(&mut self) {
        let (cmd, shift) = self.ctx.input(|i| (i.modifiers.command, i.modifiers.shift));
        if !cmd {
            return;
        }
        let ctx = self.ctx.clone();
        let pressed = |k: egui::Key| ctx.input(|i| i.key_pressed(k));
        if pressed(egui::Key::N) {
            self.new_doc();
        }
        if pressed(egui::Key::O) {
            self.open_dialog();
        }
        if pressed(egui::Key::S) {
            self.save(shift);
        }
        if pressed(egui::Key::F) {
            self.find.open = true;
            self.find.replace = false;
        }
        if pressed(egui::Key::H) {
            self.find.open = true;
            self.find.replace = true;
        }
        if pressed(egui::Key::Q) {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if pressed(egui::Key::Equals) {
            self.font_size = (self.font_size + 1.0).min(40.0);
        }
        if pressed(egui::Key::Minus) {
            self.font_size = (self.font_size - 1.0).max(10.0);
        }

        let scroll = self.ctx.input(|i| i.smooth_scroll_delta.y);
        if scroll.abs() > 0.5 {
            self.font_size = (self.font_size + scroll.signum()).clamp(10.0, 40.0);
        }
    }
}

impl eframe::App for VoiceApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        if ctx.input(|i| i.viewport().close_requested()) {
            // 关窗口前先把能落盘的都写掉，再决定要不要问。
            if self.dirty {
                self.autosave();
            }
            if self.dirty && !self.close_confirm {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.close_confirm = true;
            } else if !self.dirty && !self.close_confirm {
                self.discard_autosave();
            }
        }

        self.drain_events();
        self.hotkeys();

        let now = ctx.input(|i| i.time);
        let range = self.cursor_range();
        let follow = self.follow_cursor(range);
        let cursor = self.cursor_char();
        let (changed, new_cursor) = self.doc.tick(now, cursor, follow);
        if changed {
            if follow {
                self.set_cursor(new_cursor);
            }
            ctx.request_repaint();
        }

        // 有改动就尽快落盘；窗口切到后台时立刻写一次。
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if self.dirty && (self.last_autosave.elapsed() >= AUTOSAVE_EVERY || !focused) {
            self.autosave();
        }

        egui::Panel::top("menu").show(ui, |ui| {
            self.menu(ui);
        });
        egui::Panel::top("voice").show(ui, |ui| {
            self.voice_bar(ui);
        });
        egui::Panel::top("toolbar").show(ui, |ui| {
            self.toolbar(ui);
        });
        let status = egui::Panel::bottom("status").show(ui, |ui| {
            self.status_bar(ui);
        });

        if std::env::var("VOICEPAD_DEBUG").is_ok() {
            eprintln!(
                "root {:?} status {:?} avail {:?}",
                ui.max_rect(),
                status.response.rect,
                ui.available_rect_before_wrap()
            );
        }

        egui::CentralPanel::default().show(ui, |ui| {
            if self.find.open {
                self.find_bar(ui);
            }
            let follow = self.follow;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(follow)
                .show(ui, |ui| {
                    self.editor(ui);
                });
        });

        if ctx.input(|i| i.smooth_scroll_delta.y) > 0.5 {
            self.follow = false;
        }

        self.close_dialog();
    }
}

// ── 辅助 ────────────────────────────────────────────────

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        "C:/Windows/Fonts/Deng.ttf",
        "C:/Windows/Fonts/simhei.ttf",
        "C:/Windows/Fonts/msyh.ttc",
        "C:/Windows/Fonts/simsun.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("cjk".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .insert(0, "cjk".to_owned());
            }
            break;
        }
    }
    ctx.set_fonts(fonts);
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn line_col(text: &str, char_idx: usize) -> (usize, usize) {
    let mut line = 1;
    let mut col = 1;
    for (i, ch) in text.chars().enumerate() {
        if i >= char_idx {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

fn load_file(path: &std::path::Path) -> std::io::Result<(String, Encoding, &'static str)> {
    let bytes = std::fs::read(path)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(std::io::Error::other("文件超过 2 MB，编辑器会卡"));
    }

    let (text, enc) = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        (
            String::from_utf8_lossy(&bytes[3..]).into_owned(),
            Encoding::Utf8Bom,
        )
    } else if let Ok(s) = std::str::from_utf8(&bytes) {
        (s.to_owned(), Encoding::Utf8)
    } else {
        let (cow, _, _) = encoding_rs::GBK.decode(&bytes);
        (cow.into_owned(), Encoding::Gbk)
    };

    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    Ok((text.replace("\r\n", "\n"), enc, newline))
}

/// 先写同目录的临时文件再改名覆盖，进程被强杀也不会留下写了一半的正文。
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "voicepad".to_owned());
    let tmp = path.with_file_name(format!("{name}.tmp"));
    std::fs::write(&tmp, bytes)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(_) => {
            // 改名失败（比如另一个进程占着目标文件）时退回直接写。
            let _ = std::fs::remove_file(&tmp);
            std::fs::write(path, bytes)
        }
    }
}

/// 模型修订过 / 人事后改过的字，各给一层底色。
/// 标记已按起点排好序，用二分找，不然每帧每个字都扫一遍全部标记，文档一大界面就卡死。
fn mark_color(marks: &[(usize, usize, MarkKind)], idx: usize) -> Option<Color32> {
    let pos = marks.partition_point(|(start, _, _)| *start <= idx);
    if pos == 0 {
        return None;
    }
    let (_, end, kind) = marks[pos - 1];
    if idx >= end {
        return None;
    }
    Some(match kind {
        MarkKind::Llm => Color32::from_rgba_unmultiplied(110, 160, 235, 55),
        MarkKind::Human => Color32::from_rgba_unmultiplied(240, 190, 70, 80),
    })
}

fn change_color(ranges: &[(usize, usize, f64)], idx: usize, now: f64) -> Option<Color32> {    let mut alpha = 0.0f32;
    for (start, end, at) in ranges {
        if idx >= *start && idx < *end {
            let age = (now - at) as f32;
            let a = (1.0 - age / CHANGE_FADE_S as f32).clamp(0.0, 1.0);
            alpha = alpha.max(a);
        }
    }
    if alpha <= 0.0 {
        None
    } else {
        Some(Color32::from_rgba_unmultiplied(
            255,
            214,
            102,
            (alpha * 110.0) as u8,
        ))
    }
}

#[cfg(test)]
mod tests;
