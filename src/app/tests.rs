use egui::text::{CCursor, CCursorRange, CharIndex};
use egui::widgets::text_edit::TextEditState;

fn frame(ctx: &egui::Context, id: egui::Id, text: &mut String, t: f64) {
    let input = egui::RawInput {
        time: Some(t),
        screen_rect: Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 600.0),
        )),
        ..Default::default()
    };
    let _ = ctx.run_ui(input, |ui| {
        ui.add(egui::TextEdit::multiline(text).id(id));
    });
}

fn end_cursor(text: &str) -> CCursorRange {
    CCursorRange::one(CCursor::new(CharIndex(text.chars().count())))
}

#[test]
fn undo_snapshot_restores_text_before_programmatic_append() {
    let ctx = egui::Context::default();
    let id = egui::Id::unique("undo-test");
    let mut text = String::new();

    frame(&ctx, id, &mut text, 0.0);

    // 模拟语音写入：先记下改动前的文本，追加后手动压一个撤销点。
    let before = text.clone();
    text.push_str("你好世界");

    let mut state = TextEditState::load(&ctx, id).expect("state");
    let mut undoer = state.undoer();
    undoer.add_undo(&(end_cursor(&before), before.clone()));
    state.set_undoer(undoer);
    state.store(&ctx, id);

    // Ctrl+Z 的等价调用
    let state = TextEditState::load(&ctx, id).expect("state");
    let mut undoer = state.undoer();
    let undone = undoer.undo(&(end_cursor(&text), text.clone())).cloned();
    assert!(undone.is_some(), "语音写入应当可以撤销");
    assert_eq!(undone.unwrap().1, before);
}

#[test]
fn undo_snapshot_works_when_document_was_empty() {
    let ctx = egui::Context::default();
    let id = egui::Id::unique("undo-test-2");
    let mut text = String::new();
    frame(&ctx, id, &mut text, 0.0);

    // 空文档第一次写入
    let before = text.clone();
    text.push_str("第一段。");

    let mut state = TextEditState::load(&ctx, id).expect("state");
    let mut undoer = state.undoer();
    undoer.add_undo(&(end_cursor(&before), before.clone()));
    state.set_undoer(undoer);
    state.store(&ctx, id);

    let state = TextEditState::load(&ctx, id).expect("state");
    let mut undoer = state.undoer();
    let undone = undoer.undo(&(end_cursor(&text), text.clone())).cloned();
    assert_eq!(undone.unwrap().1, "");
}
