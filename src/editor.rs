//! 文档模型：一份可编辑正文 + 若干只读流式块。
//!
//! 流式块排在正文之后，样式与正文一致；修订结果与当前显示文本逐字对齐，
//! 形成「现场一个字一个字变」的效果。

use crate::defaults::{CHANGE_FADE_S, SEPARATOR};

#[derive(Debug)]
pub struct Document {
    pub committed: String,
    pub blocks: Vec<Block>,
}

#[derive(Debug)]
pub struct Block {
    pub seg: u64,
    /// 当前显示文本。
    pub display: String,
    /// 修订目标文本。
    pub target: String,
    /// 是否已经进入修订阶段（用于状态显示）。
    pub revising: bool,
    /// 创建这一段时插入的分隔换行长度（用于空修订时撤销这个换行）。
    pub sep_at: Option<usize>,
    /// 最近改动的字符区间（字符下标），用于淡出底色。
    pub changes: Vec<Change>,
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
            committed: String::new(),
            blocks: Vec::new(),
        }
    }

    /// 正文末尾不是换行时补一个，保证流式块从行首接上。
    pub fn ensure_separator(&mut self) {
        if !self.committed.is_empty() && !self.committed.ends_with('\n') && !SEPARATOR.is_empty() {
            self.committed.push('\n');
        }
    }

    /// 识别到新文字：追加到对应段的流式块。
    pub fn asr_append(&mut self, seg: u64, text: &str, _now: f64) -> bool {
        if text.is_empty() {
            return false;
        }
        if !self.blocks.iter().any(|b| b.seg == seg) {
            let sep_at = self.insert_separator();
            self.blocks.push(Block {
                seg,
                display: text.to_owned(),
                target: text.to_owned(),
                revising: false,
                sep_at,
                changes: Vec::new(),
            });
            return true;
        }
        if let Some(b) = self.blocks.iter_mut().find(|b| b.seg == seg) {
            b.display.push_str(text);
            b.target = b.display.clone();
            b.changes.clear();
            return true;
        }
        false
    }

    /// 创建流式段时先把段落分隔补上，返回插入后的长度（没插入返回 None）。
    fn insert_separator(&mut self) -> Option<usize> {
        if self.committed.is_empty() || self.committed.ends_with('\n') || SEPARATOR.is_empty() {
            return None;
        }
        self.committed.push('\n');
        Some(self.committed.len())
    }

    /// 这一段说完了，进入修订阶段（显示文本暂不变）。
    pub fn begin_revision(&mut self, seg: u64, raw: &str, now: f64) -> bool {
        if let Some(b) = self.blocks.iter_mut().find(|b| b.seg == seg) {
            b.revising = true;
            if b.display.is_empty() {
                b.display = raw.to_owned();
            }
            b.target = raw.to_owned();
            return true;
        }
        if raw.is_empty() {
            return false;
        }
        let sep_at = self.insert_separator();
        self.blocks.push(Block {
            seg,
            display: raw.to_owned(),
            target: raw.to_owned(),
            revising: true,
            sep_at,
            changes: Vec::new(),
        });
        let _ = now;
        true
    }

    pub fn set_target(&mut self, seg: u64, target: &str) -> bool {
        if let Some(b) = self.blocks.iter_mut().find(|b| b.seg == seg) {
            b.target = target.to_owned();
            return true;
        }
        false
    }

    /// 定稿：把流式块写入正文并移除。
    pub fn finish_block(&mut self, seg: u64, cur: &str) -> bool {
        let Some(pos) = self.blocks.iter().position(|b| b.seg == seg) else {
            return false;
        };
        let block = self.blocks.remove(pos);
        if !cur.trim().is_empty() {
            self.append_committed(cur);
        } else if let Some(len) = block.sep_at {
            // 这一段只是解释上一段的错词，正文没多出内容；把我们插的换行撤掉。
            if self.committed.len() == len && self.committed.ends_with('\n') {
                self.committed.pop();
            }
        }
        true
    }

    pub fn append_committed(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.ensure_separator();
        self.committed.push_str(text);
    }

    /// 正文最后一段（最后一个换行之后的内容）。
    pub fn last_paragraph(&self) -> String {
        self.committed
            .rsplit_once('\n')
            .map(|(_, p)| p.to_owned())
            .unwrap_or_else(|| self.committed.clone())
    }

    /// 把最后一段替换成新内容；如果用户已经改过这一段就不动。
    pub fn replace_last_paragraph(&mut self, old: &str, new: &str) -> bool {
        if self.last_paragraph() != old {
            return false;
        }
        let keep = self.committed.len() - old.len();
        self.committed.truncate(keep);
        self.committed.push_str(new);
        true
    }

    /// 每帧推进逐字变形，返回是否有变化。
    pub fn tick(&mut self, now: f64) -> bool {
        let mut changed = false;
        for b in &mut self.blocks {
            if b.display != b.target {
                if step(&mut b.display, &b.target, now, &mut b.changes) {
                    changed = true;
                }
            }
            b.changes.retain(|c| now - c.at < CHANGE_FADE_S * 3.0);
        }
        changed
    }

    /// 有没有正在进行的逐字变形。
    pub fn char_count(&self) -> usize {
        self.committed.chars().count()
            + self
                .blocks
                .iter()
                .map(|b| b.display.chars().count())
                .sum::<usize>()
    }

    pub fn paragraph_count(&self) -> usize {
        let text = format!("{}{}", self.committed, self.blocks.iter().map(|b| b.display.as_str()).collect::<String>());
        if text.trim().is_empty() {
            0
        } else {
            text.lines().filter(|l| !l.trim().is_empty()).count().max(1)
        }
    }
}

/// 朝目标文本推进一小步：优先替换第一个不一致处，其次追加或删除。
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
        changes.push(Change {
            start: i,
            end,
            at: now,
        });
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
    changes.push(Change {
        start: i,
        end,
        at: now,
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(doc: &mut Document) {
        for _ in 0..500 {
            if !doc.tick(0.0) {
                break;
            }
        }
    }

    #[test]
    fn morphs_character_by_character_to_target() {
        let mut doc = Document::new();
        doc.asr_append(1, "中午吃饭就是把合理，八是数字的八", 0.0);
        doc.begin_revision(1, "中午吃饭就是把合理，八是数字的八", 0.0);
        doc.set_target(1, "中午吃饭就是八合里。");
        settle(&mut doc);
        assert_eq!(doc.blocks[0].display, "中午吃饭就是八合里。");
    }

    #[test]
    fn inserts_separator_before_stream_block() {
        let mut doc = Document::new();
        doc.append_committed("第一段。");
        doc.asr_append(1, "第二段", 0.0);
        assert_eq!(doc.committed, "第一段。\n");
        settle(&mut doc);
        doc.finish_block(1, "第二段。");
        assert_eq!(doc.committed, "第一段。\n第二段。");
    }

    #[test]
    fn replaces_last_paragraph_only_when_unchanged() {
        let mut doc = Document::new();
        doc.append_committed("中午吃饭就是把合理。");
        assert!(doc.replace_last_paragraph("中午吃饭就是把合理。", "中午吃饭就是八合里。"));
        assert!(!doc.replace_last_paragraph("中午吃饭就是把合理。", "别的"));
        assert_eq!(doc.committed, "中午吃饭就是八合里。");
    }

    #[test]
    fn empty_revision_leaves_document_untouched() {
        let mut doc = Document::new();
        doc.append_committed("上一段。");
        doc.asr_append(2, "八是数字的八", 0.0);
        doc.begin_revision(2, "八是数字的八", 0.0);
        doc.finish_block(2, "");
        assert_eq!(doc.committed, "上一段。");
        assert!(doc.blocks.is_empty());
    }
}

