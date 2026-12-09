//! 文档模型：只有一份正文，语音识别与修订的结果都直接写进里面。
//!
//! 正在说的那一段是正文末尾的一段字符，修订时按字符逐步把它改成目标文本，
//! 光标跟着文字走，看起来就是「正在输入」。

use crate::defaults::{CHANGE_FADE_S, SEPARATOR};

#[derive(Debug)]
pub struct Document {
    pub text: String,
    pub seg: Option<Segment>,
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
        }
    }

    /// 识别到新文字：直接追加到正文。
    pub fn asr_append(&mut self, id: u64, delta: &str, cursor: usize) -> (bool, usize) {
        if delta.is_empty() {
            return (false, cursor);
        }

        if self.seg.as_ref().map(|s| s.id) != Some(id) {
            let at_end = cursor >= self.text.chars().count();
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
                cursor_at_end: at_end,
            });
        }

        let seg = self.seg.as_mut().expect("segment exists");
        let start_chars = self.text[..seg.start].chars().count();
        let before_chars = self.text[seg.start..].chars().count();

        self.text.push_str(delta);

        let display = self.text[seg.start..].to_owned();
        seg.target = display;
        let after_chars = self.text[seg.start..].chars().count();

        let cursor = if seg.cursor_at_end {
            start_chars + after_chars
        } else if cursor >= start_chars {
            cursor + after_chars - before_chars
        } else {
            cursor
        };
        (true, cursor)
    }

    /// 这一段说完了，进入修订阶段。
    pub fn begin_revision(&mut self, id: u64, raw: &str) -> bool {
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
    pub fn finish(&mut self, id: u64, cur: &str, cursor: usize) -> (bool, usize) {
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

        let cursor = if seg.cursor_at_end {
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

    /// 每帧推进逐字变形，返回是否有变化和新的光标位置。
    pub fn tick(&mut self, now: f64, cursor: usize) -> (bool, usize) {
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
        let before_chars = self.text[seg.start..].chars().count();
        self.text.truncate(seg.start);
        self.text.push_str(&display);
        let after_chars = display.chars().count();

        let cursor = if seg.cursor_at_end || cursor >= start_chars + before_chars {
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
        true
    }

    /// 流式段之前的最后一段（送 LLM 的「上一段」）。
    pub fn prev_paragraph(&self) -> String {
        let head = match &self.seg {
            Some(seg) => &self.text[..seg.start],
            None => &self.text,
        };
        let head = head.strip_suffix('\n').unwrap_or(head);
        head.rsplit_once('\n')
            .map(|(_, p)| p.to_owned())
            .unwrap_or_else(|| head.to_owned())
    }

    /// 流式段之前的正文（送 LLM 的「前文」）。
    pub fn head_text(&self) -> &str {
        match &self.seg {
            Some(seg) => &self.text[..seg.start],
            None => &self.text,
        }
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
        text[self.start..] == self.target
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
mod tests {
    use super::*;

    fn settle(doc: &mut Document, cursor: usize) -> usize {
        let mut cursor = cursor;
        for _ in 0..500 {
            let (changed, c) = doc.tick(0.0, cursor);
            cursor = c;
            if !changed {
                break;
            }
        }
        cursor
    }

    #[test]
    fn typed_text_lands_in_document_and_cursor_follows() {
        let mut doc = Document::new();
        let (changed, cursor) = doc.asr_append(1, "中午吃饭", 0);
        assert!(changed);
        assert_eq!(doc.text, "中午吃饭");
        assert_eq!(cursor, 4, "光标应在最后一个字后面");
    }

    #[test]
    fn morphs_segment_in_place() {
        let mut doc = Document::new();
        let (_, cursor) = doc.asr_append(1, "中午吃饭就是把合理，八是数字的八", 0);
        doc.begin_revision(1, "中午吃饭就是把合理，八是数字的八");
        doc.set_target(1, "中午吃饭就是八合里。");
        let cursor = settle(&mut doc, cursor);
        assert_eq!(doc.text, "中午吃饭就是八合里。");
        assert_eq!(cursor, doc.text.chars().count());
    }

    #[test]
    fn new_segment_starts_on_new_line() {
        let mut doc = Document::new();
        doc.asr_append(1, "第一段。", 0);
        doc.begin_revision(1, "第一段。");
        doc.finish(1, "第一段。", 4);
        doc.asr_append(2, "第二段", 4);
        assert_eq!(doc.text, "第一段。\n第二段");
        doc.finish(2, "第二段。", 0);
        assert_eq!(doc.text, "第一段。\n第二段。");
    }

    #[test]
    fn empty_finish_removes_added_newline() {
        let mut doc = Document::new();
        doc.asr_append(1, "中午吃饭就是把合理。", 0);
        doc.finish(1, "中午吃饭就是把合理。", 0);
        doc.asr_append(2, "八是数字的八", 9);
        assert_eq!(doc.text, "中午吃饭就是把合理。\n八是数字的八");
        doc.finish(2, "", 0);
        assert_eq!(doc.text, "中午吃饭就是把合理。");
    }

    #[test]
    fn replaces_previous_paragraph_before_segment() {
        let mut doc = Document::new();
        doc.asr_append(1, "中午吃饭就是把合理。", 0);
        doc.finish(1, "中午吃饭就是把合理。", 0);
        doc.asr_append(2, "八是数字的八", 9);
        assert!(doc.replace_prev_paragraph("中午吃饭就是把合理。", "中午吃饭就是八合里。"));
        assert_eq!(doc.prev_paragraph(), "中午吃饭就是八合里。");
        assert!(!doc.replace_prev_paragraph("中午吃饭就是把合理。", "别的"));
    }

    #[test]
    fn settle_keeps_current_text() {
        let mut doc = Document::new();
        doc.asr_append(1, "还没说完", 0);
        doc.settle();
        assert_eq!(doc.text, "还没说完");
        assert!(doc.seg.is_none());
    }
}
