//! 文档模型：只有一份正文，语音识别与修订的结果都直接写进里面。
//!
//! 正在说的那一段是正文末尾的一段字符，修订时按字符逐步把它改成目标文本，
//! 光标跟着文字走，看起来就是「正在输入」。

use crate::defaults::{CHANGE_FADE_S, SEPARATOR};

#[derive(Debug)]
pub struct Document {
    pub text: String,
    pub seg: Option<Segment>,
    /// 正文里哪些字是大模型改的、哪些是人事后改的，按字符下标记。
    pub marks: Vec<Mark>,
}

/// 一段文字的来历，用来给正文上色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkKind {
    /// 大模型修订出来的。
    Llm,
    /// 用户自己改的。
    Human,
}

#[derive(Debug, Clone, Copy)]
pub struct Mark {
    /// 起始字符下标（含）。
    pub start: usize,
    /// 结束字符下标（不含）。
    pub end: usize,
    pub kind: MarkKind,
}

#[derive(Debug)]
pub struct Segment {
    pub id: u64,
    /// 这一段在正文里的起始字节位置。
    pub start: usize,
    /// 开段时补的那个换行之后的长度，用于空修订时把换行撤掉。
    pub sep_at: Option<usize>,
    /// 修订目标文本。
    pub target: String,
    /// 是否已经进入修订阶段。
    pub revising: bool,
    /// 最近改动的字符区间（相对这一段），用于淡出底色。
    pub changes: Vec<Change>,
    /// 光标原本在文末时，让它跟着文字走。
    pub cursor_at_end: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Change {
    pub start: usize,
    pub end: usize,
    pub at: f64,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    pub fn new() -> Self {
        Self {
            text: String::new(),
            seg: None,
            marks: Vec::new(),
        }
    }

    /// 正文里每种来历的字符区间，给界面上色用。
    pub fn mark_ranges(&self) -> Vec<(usize, usize, MarkKind)> {
        self.marks.iter().map(|m| (m.start, m.end, m.kind)).collect()
    }

    /// 精确记录一次人工修改：从 `start` 起的 `removed` 个字被替换成 `inserted` 个字。
    /// 同长度的替换（删几个又打几个）也能正确清掉旧颜色并标成人工修改色。
    pub fn note_human_edit_range(&mut self, start: usize, removed: usize, inserted: usize) {
        let end = start + removed;
        self.clear_marks(start, end);
        let delta = inserted as isize - removed as isize;
        if delta != 0 {
            for m in self.marks.iter_mut() {
                if m.start >= end {
                    m.start = (m.start as isize + delta).max(0) as usize;
                    m.end = (m.end as isize + delta).max(0) as usize;
                }
            }
        }
        if inserted > 0 {
            self.marks.push(Mark {
                start,
                end: start + inserted,
                kind: MarkKind::Human,
            });
        }
        self.normalize_marks();
    }

    /// 把 [start, end) 范围内的标记裁掉。
    fn clear_marks(&mut self, start: usize, end: usize) {
        let mut out = Vec::with_capacity(self.marks.len() + 2);
        for m in self.marks.drain(..) {
            if m.end <= start || m.start >= end {
                out.push(m);
                continue;
            }
            if m.start < start {
                out.push(Mark { end: start, ..m });
            }
            if m.end > end {
                out.push(Mark { start: end, ..m });
            }
        }
        self.marks = out;
    }

    /// 排序、合并相邻同类，丢掉空段。
    fn normalize_marks(&mut self) {
        self.marks.retain(|m| m.end > m.start);
        self.marks.sort_by_key(|m| m.start);
        let mut out: Vec<Mark> = Vec::with_capacity(self.marks.len());
        for m in self.marks.drain(..) {
            match out.last_mut() {
                Some(last) if last.kind == m.kind && last.end >= m.start => {
                    last.end = last.end.max(m.end);
                }
                _ => out.push(m),
            }
        }
        // 长时间使用会攒下很多小段标记，留最近一段就够，别让渲染和内存无上限增长。
        const KEEP: usize = 400;
        if out.len() > KEEP {
            out.drain(..out.len() - KEEP);
        }
        self.marks = out;
    }

    /// 识别到新文字：直接追加到正文。`follow` 为 true 时光标跟到文末。
    pub fn asr_append(&mut self, id: u64, delta: &str, cursor: usize, follow: bool) -> (bool, usize) {
        if delta.is_empty() {
            return (false, cursor);
        }
        self.reanchor();
        if self.seg.as_ref().map(|s| s.id) != Some(id) {
            let mut sep_at = None;
            if !self.text.is_empty() && !self.text.ends_with('\n') && !SEPARATOR.is_empty() {
                self.text.push('\n');
                sep_at = Some(self.text.len());
            }
            let start = self.text.len();
            self.seg = Some(Segment {
                id,
                start,
                sep_at,
                target: String::new(),
                revising: false,
                changes: Vec::new(),
                cursor_at_end: follow,
            });
        }

        let seg_start = match self.seg.as_mut() {
            Some(seg) => {
                seg.cursor_at_end = follow;
                seg.start
            }
            None => return (false, cursor),
        };
        let start_chars = self.text[..seg_start].chars().count();
        let before_chars = self.text[seg_start..].chars().count();

        self.text.push_str(delta);
        // 正在说的这一段不算任何来历，旧标记作废。
        self.clear_marks(start_chars, usize::MAX);

        let display = self.text[seg_start..].to_owned();
        if let Some(seg) = self.seg.as_mut() {
            seg.target = display;
        }
        let after_chars = self.text[seg_start..].chars().count();

        let cursor = if follow {
            start_chars + after_chars
        } else if cursor >= start_chars {
            cursor + after_chars - before_chars
        } else {
            cursor
        };
        (true, cursor)
    }

    /// 本地流式识别返回的是「整段最新假设」，直接替换这一段。
    pub fn set_segment_text(
        &mut self,
        id: u64,
        text: &str,
        cursor: usize,
        follow: bool,
    ) -> (bool, usize) {
        self.reanchor();
        if self.seg.as_ref().map(|s| s.id) != Some(id) {
            let mut sep_at = None;
            if !self.text.is_empty() && !self.text.ends_with('\n') && !SEPARATOR.is_empty() {
                self.text.push('\n');
                sep_at = Some(self.text.len());
            }
            let start = self.text.len();
            self.seg = Some(Segment {
                id,
                start,
                sep_at,
                target: text.to_owned(),
                revising: false,
                changes: Vec::new(),
                cursor_at_end: follow,
            });
            self.text.push_str(text);
            let start_chars = self.text[..start].chars().count();
            let cursor = if follow {
                start_chars + text.chars().count()
            } else {
                cursor
            };
            return (true, cursor);
        }

        let seg = self.seg.as_mut().expect("segment exists");
        seg.cursor_at_end = follow;
        let seg_start = seg.start;
        if self.text[seg_start..] == *text {
            return (false, cursor);
        }

        let start_chars = self.text[..seg_start].chars().count();
        let before_chars = self.text[seg_start..].chars().count();
        self.text.truncate(seg_start);
        self.text.push_str(text);
        // 这一段是识别结果，同位置的旧颜色标记作废。
        self.clear_marks(start_chars, usize::MAX);
        if let Some(seg) = self.seg.as_mut() {
            seg.target = text.to_owned();
            seg.changes.clear();
        }
        let after_chars = text.chars().count();

        let cursor = if follow {
            start_chars + after_chars
        } else if cursor >= start_chars + before_chars {
            start_chars + after_chars
        } else if cursor >= start_chars {
            start_chars + (cursor - start_chars).min(after_chars)
        } else {
            cursor
        };
        (true, cursor)
    }

    /// 这一段说完了，进入修订阶段。
    pub fn begin_revision(&mut self, id: u64, raw: &str) -> bool {
        self.reanchor();
        let Some(seg) = self.seg.as_mut() else {
            return false;
        };
        if seg.id != id {
            return false;
        }
        seg.revising = true;
        if raw.is_empty() {
            seg.target = self.text[seg.start..].to_owned();
        } else {
            seg.target = raw.to_owned();
        }
        true
    }

    pub fn set_target(&mut self, id: u64, target: &str) -> bool {
        let Some(seg) = self.seg.as_mut() else {
            return false;
        };
        if seg.id != id {
            return false;
        }
        seg.target = target.to_owned();
        true
    }

    /// 定稿：把这一段改成最终文本。`cur` 为空表示这段只是解释上一段的错词。
    pub fn finish(&mut self, id: u64, cur: &str, cursor: usize, follow: bool) -> (bool, usize) {
        self.reanchor();
        let Some(seg) = self.seg.take() else {
            return (false, cursor);
        };
        if seg.id != id {
            self.seg = Some(seg);
            return (false, cursor);
        }

        let seg_start = seg.start;
        let start_chars = self.text[..seg_start].chars().count();
        let before_chars = self.text[seg_start..].chars().count();

        self.text.truncate(seg_start);

        let mut removed_newline = false;
        if cur.trim().is_empty() {
            if let Some(len) = seg.sep_at {
                if self.text.len() == len && self.text.ends_with('\n') {
                    self.text.pop();
                    removed_newline = true;
                }
            }
        } else {
            self.text.push_str(cur);
        }

        let start_chars = start_chars.saturating_sub(usize::from(removed_newline));
        let after_chars = self.text[seg_start.min(self.text.len())..].chars().count();

        // 这段换成了大模型修订的文本：整段标成「模型改的」，旧的标记作废。
        self.clear_marks(start_chars, usize::MAX);
        if !cur.trim().is_empty() && after_chars > 0 {
            self.marks.push(Mark {
                start: start_chars,
                end: start_chars + after_chars,
                kind: MarkKind::Llm,
            });
            self.normalize_marks();
        }

        let cursor = if follow {
            start_chars + after_chars
        } else if cursor >= start_chars + before_chars {
            start_chars + after_chars
        } else if cursor >= start_chars {
            start_chars + (cursor - start_chars).min(after_chars)
        } else {
            cursor
        };
        (true, cursor)
    }

    /// 静音或保存时，把正在说的这一段按当前文字原样定稿。
    pub fn settle(&mut self) {
        self.seg = None;
    }

    /// 用户在段前插入/删除了文字：把段的起点跟着挪，流式才继续对得上位置。
    pub fn shift_segment(&mut self, delta: isize) {
        if let Some(seg) = self.seg.as_mut() {
            let shifted = seg.start as isize + delta;
            seg.start = shifted.max(0) as usize;
        }
        self.reanchor();
    }

    /// 兜底：段起点必须在字符边界内。用户在段内编辑、或者外部直接改了正文，
    /// 都可能让它落到半个汉字中间，那时任何切片都会 panic。
    fn reanchor(&mut self) {
        if let Some(seg) = self.seg.as_mut() {
            let mut s = seg.start.min(self.text.len());
            while s > 0 && !self.text.is_char_boundary(s) {
                s -= 1;
            }
            seg.start = s;
        }
    }

    /// 每帧推进逐字变形，返回是否有变化和新的光标位置。
    pub fn tick(&mut self, now: f64, cursor: usize, follow: bool) -> (bool, usize) {
        self.reanchor();
        let Some(seg) = self.seg.as_mut() else {
            return (false, cursor);
        };
        if seg.display_equals_target(&self.text) {
            seg.changes.retain(|c| now - c.at < CHANGE_FADE_S * 3.0);
            return (false, cursor);
        }

        let mut display = self.text[seg.start..].to_owned();
        let changed = step(&mut display, &seg.target, now, &mut seg.changes);
        seg.changes.retain(|c| now - c.at < CHANGE_FADE_S * 3.0);
        if !changed {
            return (false, cursor);
        }

        let start_chars = self.text[..seg.start].chars().count();
        self.text.truncate(seg.start);
        self.text.push_str(&display);
        let after_chars = display.chars().count();

        let cursor = if follow || seg.cursor_at_end {
            start_chars + after_chars
        } else if cursor >= start_chars {
            start_chars + (cursor - start_chars).min(after_chars)
        } else {
            cursor
        };
        (true, cursor)
    }

    /// 修订时可能顺带改上一段：只在用户没动过它时替换。
    pub fn replace_prev_paragraph(&mut self, old: &str, new: &str) -> bool {
        self.reanchor();
        let start = self.seg.as_ref().map(|s| s.start).unwrap_or(self.text.len());
        let head_full = &self.text[..start];
        let (head, sep) = match head_full.strip_suffix('\n') {
            Some(h) => (h, "\n"),
            None => (head_full, ""),
        };
        let last = head.rsplit_once('\n').map(|(_, p)| p).unwrap_or(head);
        if last != old {
            return false;
        }

        let keep = head.len() - last.len();
        let old_start_chars = self.text[..keep].chars().count();
        let old_chars = last.chars().count();
        let new_chars = new.chars().count();
        let delta_chars = new_chars as isize - old_chars as isize;

        let mut text = String::with_capacity(self.text.len() + new.len());
        text.push_str(&head[..keep]);
        text.push_str(new);
        text.push_str(sep);
        text.push_str(&self.text[start..]);

        let delta = text.len() as isize - self.text.len() as isize;
        self.text = text;
        if let Some(seg) = self.seg.as_mut() {
            seg.start = (seg.start as isize + delta).max(0) as usize;
        }

        // 上一段被模型改写后，颜色标记必须跟着正文一起改：
        // 清掉旧上一段的标记，后面的标记按字符数平移，新上一段整段标成模型改的。
        let old_end_chars = old_start_chars + old_chars;
        self.clear_marks(old_start_chars, old_end_chars);
        if delta_chars != 0 {
            for m in self.marks.iter_mut() {
                if m.start >= old_end_chars {
                    m.start = (m.start as isize + delta_chars).max(0) as usize;
                    m.end = (m.end as isize + delta_chars).max(0) as usize;
                }
            }
        }
        if new_chars > 0 {
            self.marks.push(Mark {
                start: old_start_chars,
                end: old_start_chars + new_chars,
                kind: MarkKind::Llm,
            });
        }
        self.normalize_marks();
        true
    }

    /// 当前正在说的这一段（含用户已手动改过的部分）。没有流式段时返回 None。
    pub fn segment_text(&self) -> Option<String> {
        self.seg.as_ref()?;
        let start = self.safe_start();
        Some(self.text[start..].to_owned())
    }

    /// 流式段之前的最后一段（送 LLM 的「上一段」）。
    pub fn prev_paragraph(&self) -> String {
        let head = &self.text[..self.safe_start()];
        let head = head.strip_suffix('\n').unwrap_or(head);
        head.rsplit_once('\n')
            .map(|(_, p)| p.to_owned())
            .unwrap_or_else(|| head.to_owned())
    }

    /// 流式段之前的正文（送 LLM 的「前文」）。
    pub fn head_text(&self) -> &str {
        &self.text[..self.safe_start()]
    }

    /// 段起点的安全版本：落在半个汉字中间时往回退到边界（只读路径用）。
    fn safe_start(&self) -> usize {
        let mut s = match &self.seg {
            Some(seg) => seg.start,
            None => self.text.len(),
        }
        .min(self.text.len());
        while s > 0 && !self.text.is_char_boundary(s) {
            s -= 1;
        }
        s
    }

    pub fn char_count(&self) -> usize {
        self.text.chars().count()
    }

    pub fn paragraph_count(&self) -> usize {
        if self.text.trim().is_empty() {
            0
        } else {
            self.text.lines().filter(|l| !l.trim().is_empty()).count().max(1)
        }
    }
}

impl Segment {
    fn display_equals_target(&self, text: &str) -> bool {
        let mut s = self.start.min(text.len());
        while s > 0 && !text.is_char_boundary(s) {
            s -= 1;
        }
        text[s..] == self.target
    }
}

/// 朝目标文本推进一小步：先替换第一个不一致处，其次追加或删除。
fn step(display: &mut String, target: &str, now: f64, changes: &mut Vec<Change>) -> bool {
    let d: Vec<char> = display.chars().collect();
    let t: Vec<char> = target.chars().collect();
    let n = d.len().min(t.len());

    let mut i = 0;
    while i < n && d[i] == t[i] {
        i += 1;
    }
    if i == n && d.len() == t.len() {
        return false;
    }

    let remaining = d.len().max(t.len()) - i;
    let budget = (1 + remaining / 10).clamp(1, 12);

    if i >= d.len() {
        let end = (i + budget).min(t.len());
        display.extend(t[i..end].iter());
        changes.push(Change { start: i, end, at: now });
        return true;
    }

    if i >= t.len() {
        let end = (i + budget).min(d.len());
        let nd: String = d[..i].iter().chain(d[end..].iter()).collect();
        *display = nd;
        changes.push(Change {
            start: i,
            end: i + 1,
            at: now,
        });
        return true;
    }

    let end = (i + budget).min(d.len()).min(t.len());
    let mut nd = d;
    nd[i..end].copy_from_slice(&t[i..end]);
    *display = nd.into_iter().collect();
    changes.push(Change { start: i, end, at: now });
    true
}

#[cfg(test)]
mod tests;
