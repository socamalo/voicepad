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
fn replacing_previous_paragraph_keeps_color_marks_aligned() {
    let mut doc = Document::new();
    doc.asr_append(1, "旧上一段九字。", 0, true);
    doc.finish(1, "旧上一段九字。", 0, true);
    doc.asr_append(2, "八是数字的八", 0, true);
    assert_eq!(doc.mark_ranges(), vec![(0, 7, MarkKind::Llm)]);

    // 模型把上一段改短了：旧标记必须清掉，新上一段重新标成模型改的，
    // 不能留一段超长的蓝色盖到下一段开头。
    assert!(doc.replace_prev_paragraph("旧上一段九字。", "新的上一段。"));
    let marks = doc.mark_ranges();
    assert_eq!(marks, vec![(0, 6, MarkKind::Llm)]);
    assert_eq!(doc.text, "新的上一段。\n八是数字的八");
}

#[test]
fn same_length_human_replacement_is_marked() {
    let mut doc = Document::new();
    doc.text = "模型修订文本".to_owned();
    doc.marks.push(Mark {
        start: 0,
        end: 6,
        kind: MarkKind::Llm,
    });
    // 把「修订」两个字换成同样长度的「人工」
    doc.note_human_edit_range(2, 2, 2);
    let marks = doc.mark_ranges();
    assert!(marks.contains(&(2, 4, MarkKind::Human)), "{marks:?}");
    assert!(marks.iter().all(|m| *m != (2, 4, MarkKind::Llm)));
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

#[test]
fn shift_segment_keeps_streaming_alive_after_edit_before_it() {
    let mut doc = Document::new();
    doc.asr_append(1, "前文", 0, true);
    doc.finish(1, "前文", 2, true);
    doc.asr_append(2, "你好", 3, true);
    assert_eq!(doc.text, "前文\n你好");

    // 用户在段前（文档最前面）用输入法打了两个汉字
    doc.text.insert_str(0, "标题");
    doc.shift_segment("标题".len() as isize);

    let (changed, _) = doc.set_segment_text(2, "你好世界", 0, true);
    assert!(changed);
    assert_eq!(doc.text, "标题前文\n你好世界");
}

#[test]
fn segment_start_mid_character_does_not_panic() {
    let mut doc = Document::new();
    doc.asr_append(1, "前文", 0, true);
    doc.finish(1, "前文", 2, true);
    doc.asr_append(2, "你好", 3, true);
    let start = doc.seg.as_ref().unwrap().start;
    assert_eq!(start, 7, "「前文\\n」6 字节 + 段落换行后应为 7");

    // 模拟用户直接改字符串（输入法合成、撤销等），段起点落到「文」字中间
    doc.text.insert_str(0, "ab");
    assert!(!doc.text.is_char_boundary(start));

    // 任何后续流式/修订操作都不能 panic
    let _ = doc.set_segment_text(2, "你好世界", 0, true);
    let _ = doc.tick(0.0, 0, true);
    let _ = doc.finish(2, "你好世界", 0, true);
}

#[test]
fn shift_segment_never_goes_negative() {
    let mut doc = Document::new();
    doc.asr_append(1, "abc", 0, true);
    doc.shift_segment(-100);
    assert_eq!(doc.seg.as_ref().unwrap().start, 0);
}
