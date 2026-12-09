//! 性能基准：分别量「正文不动只流式」「边打字」两种每帧成本。

use std::sync::Arc;
use std::time::Instant;

use egui::text::{LayoutJob, TextFormat};
use egui::widgets::text_edit::TextBuffer;
use egui::{Color32, FontId};

use crate::editor::Document;

#[derive(Default)]
struct Cache {
    key: Option<(u64, u32, u32)>,
    galley: Option<Arc<egui::Galley>>,
}

pub fn run() -> anyhow::Result<()> {
    let ctx = egui::Context::default();

    for size in [10_000usize, 100_000, 500_000] {
        let mut text: String = "测试文字".repeat(size / 4 + 1);
        let mut cache = Cache::default();
        let mut live = String::from("正在说的这一小段");

        // 预热
        frame(&ctx, &mut text, &mut cache, &live);

        // 场景一：正文不动，只有流式块在长（真实的说话场景）
        let frames = 120;
        let start = Instant::now();
        let mut worst = 0.0f64;
        for _ in 0..frames {
            let t = Instant::now();
            live.push_str("新增四个字");
            frame(&ctx, &mut text, &mut cache, &live);
            worst = worst.max(t.elapsed().as_secs_f64() * 1000.0);
        }
        let stream = start.elapsed().as_secs_f64() * 1000.0 / frames as f64;

        // 场景二：正文每帧追加（等于持续打字）
        let start = Instant::now();
        let mut worst_edit = 0.0f64;
        for _ in 0..frames {
            let t = Instant::now();
            text.push_str("打字");
            frame(&ctx, &mut text, &mut cache, &live);
            worst_edit = worst_edit.max(t.elapsed().as_secs_f64() * 1000.0);
        }
        let edit = start.elapsed().as_secs_f64() * 1000.0 / frames as f64;

        println!(
            "{size:>7} 字：流式 {stream:6.2} ms/帧（最慢 {worst:5.1}）  打字 {edit:7.2} ms/帧（最慢 {worst_edit:6.1}）"
        );
    }

    // 逐字变形成本
    let mut doc = Document::new();
    doc.asr_append(1, &"原始语音文字".repeat(250), 0, true);
    doc.begin_revision(1, "");
    doc.set_target(1, &"修订后的文字".repeat(200));
    let start = Instant::now();
    let mut steps = 0;
    let mut cursor = 0;
    for _ in 0..2000 {
        let (changed, c) = doc.tick(0.0, cursor, true);
        cursor = c;
        if !changed {
            break;
        }
        steps += 1;
    }
    println!(
        "逐字变形：{steps} 步，共 {:.1} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );

    Ok(())
}

fn frame(ctx: &egui::Context, text: &mut String, cache: &mut Cache, live: &str) {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    };

    let _ = ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            let font = FontId::proportional(17.0);
            let color = ui.visuals().text_color();
            let mut layouter = |ui: &egui::Ui,
                                buffer: &dyn TextBuffer,
                                wrap: f32|
             -> Arc<egui::Galley> {
                let t = buffer.as_str();
                let key = (hash(t.as_bytes()), wrap.to_bits(), 17u32);
                if cache.key == Some(key) {
                    if let Some(g) = &cache.galley {
                        return g.clone();
                    }
                }
                let g = ui
                    .ctx()
                    .fonts_mut(|f| f.layout(t.to_owned(), font.clone(), color, wrap));
                cache.key = Some(key);
                cache.galley = Some(g.clone());
                g
            };
            let _ = egui::TextEdit::multiline(text)
                .frame(egui::Frame::NONE)
                .desired_width(f32::INFINITY)
                .layouter(&mut layouter)
                .show(ui);

            let mut job = LayoutJob::default();
            job.wrap.max_width = ui.available_width();
            job.append(
                live,
                0.0,
                TextFormat {
                    font_id: font.clone(),
                    color,
                    background: Color32::TRANSPARENT,
                    ..Default::default()
                },
            );
            ui.add(egui::Label::new(job));
        });
    });
}

fn hash(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}
