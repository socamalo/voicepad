use super::*;

fn settle(doc: &mut Document, cursor: usize) -> usize {
    let mut cursor = cursor;
    for _ in 0..500 {
        let (changed, c) = doc.tick(0.0, cursor, true);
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
    let (changed, cursor) = doc.asr_append(1, "中午吃饭", 0, true);
    assert!(changed);
    assert_eq!(doc.text, "中午吃饭");
    assert_eq!(cursor, 4, "光标应在最后一个字后面");
}

#[test]
fn morphs_segment_in_place() {
    let mut doc = Document::new();
    let (_, cursor) = doc.asr_append(1, "中午吃饭就是把合理，八是数字的八", 0, true);
    doc.begin_revision(1, "中午吃饭就是把合理，八是数字的八");
    doc.set_target(1, "中午吃饭就是八合里。");
    let cursor = settle(&mut doc, cursor);
    assert_eq!(doc.text, "中午吃饭就是八合里。");
    assert_eq!(cursor, doc.text.chars().count());
}

#[test]
fn keeps_user_cursor_when_not_following() {
    let mut doc = Document::new();
    doc.asr_append(1, "第一句", 0, true);
    let (_, cursor) = doc.asr_append(1, "第二句", 2, false);
    assert_eq!(doc.text, "第一句第二句");
    assert_eq!(cursor, 5, "插入点在光标之后时，光标按增量右移");
}

#[test]
fn new_segment_starts_on_new_line() {
    let mut doc = Document::new();
    doc.asr_append(1, "第一段。", 0, true);
    doc.begin_revision(1, "第一段。");
    doc.finish(1, "第一段。", 4, true);
    doc.asr_append(2, "第二段", 4, true);
    assert_eq!(doc.text, "第一段。\n第二段");
    doc.finish(2, "第二段。", 0, true);
    assert_eq!(doc.text, "第一段。\n第二段。");
}

#[test]
fn empty_finish_removes_added_newline() {
    let mut doc = Document::new();
    doc.asr_append(1, "中午吃饭就是把合理。", 0, true);
    doc.finish(1, "中午吃饭就是把合理。", 0, true);
    doc.asr_append(2, "八是数字的八", 9, true);
    assert_eq!(doc.text, "中午吃饭就是把合理。\n八是数字的八");
    doc.finish(2, "", 0, true);
    assert_eq!(doc.text, "中午吃饭就是把合理。");
}

#[test]
fn replaces_previous_paragraph_before_segment() {
    let mut doc = Document::new();
    doc.asr_append(1, "中午吃饭就是把合理。", 0, true);
    doc.finish(1, "中午吃饭就是把合理。", 0, true);
    doc.asr_append(2, "八是数字的八", 9, true);
    assert!(doc.replace_prev_paragraph("中午吃饭就是把合理。", "中午吃饭就是八合里。"));
    assert_eq!(doc.prev_paragraph(), "中午吃饭就是八合里。");
    assert!(!doc.replace_prev_paragraph("中午吃饭就是把合理。", "别的"));
}

#[test]
fn streaming_hypothesis_replaces_segment_text() {
    let mut doc = Document::new();
    let (_, cursor) = doc.set_segment_text(1, "中午吃", 0, true);
    assert_eq!(doc.text, "中午吃");
    let (changed, cursor) = doc.set_segment_text(1, "中午吃饭就是八合里", cursor, true);
    assert!(changed);
    assert_eq!(doc.text, "中午吃饭就是八合里");
    assert_eq!(cursor, 9);
}

#[test]
fn settle_keeps_current_text() {
    let mut doc = Document::new();
    doc.asr_append(1, "还没说完", 0, true);
    doc.settle();
    assert_eq!(doc.text, "还没说完");
    assert!(doc.seg.is_none());
}
