#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod asr;
mod asr_bench;
mod audio;
mod bench;
mod config;
mod defaults;
mod editor;
mod llm;
mod local_asr;
mod logging;
mod priority;
mod pipeline;
mod prompt;
mod smoke;
mod sse;

use std::path::{Path, PathBuf};

use anyhow::Result;

enum Mode {
    Gui,
    CheckConfig,
    Devices,
    AudioProbe(u32),
    Bench,
    BenchAsr(PathBuf),
    Transcribe(PathBuf),
    ProbeLlm(String),
}

fn main() {
    logging::init();
    logging::info(format!(
        "启动 voicepad {}（{}，{}）",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    priority::tune();
    if let Err(e) = run() {
        logging::error(format!("{e:#}"));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut config_path = config::default_path();
    let mut mode = Mode::Gui;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config" => {
                i += 1;
                if let Some(p) = args.get(i) {
                    config_path = PathBuf::from(p);
                }
            }
            "--check-config" => mode = Mode::CheckConfig,
            "--devices" => mode = Mode::Devices,
            "--audio-probe" => {
                let secs = args
                    .get(i + 1)
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(3);
                if args.get(i + 1).and_then(|s| s.parse::<u32>().ok()).is_some() {
                    i += 1;
                }
                mode = Mode::AudioProbe(secs);
            }
            "--bench" => mode = Mode::Bench,
            "--bench-asr" => {
                i += 1;
                if let Some(p) = args.get(i) {
                    mode = Mode::BenchAsr(PathBuf::from(p));
                }
            }
            "--transcribe-file" => {
                i += 1;
                if let Some(p) = args.get(i) {
                    mode = Mode::Transcribe(PathBuf::from(p));
                }
            }
            "--probe-llm" => {
                i += 1;
                let text = args
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| {
                        "呃，我们用O喷AI的API测试rtt延迟，大概呢两百毫秒，就是说还行。".to_owned()
                    });
                mode = Mode::ProbeLlm(text);
            }
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            other => {
                eprintln!("未知参数：{other}");
                print_help();
                return Ok(());
            }
        }
        i += 1;
    }

    match mode {
        Mode::CheckConfig => check_config(&config_path),
        Mode::Devices => list_devices(),
        Mode::AudioProbe(secs) => audio::capture::probe(secs),
        Mode::Bench => bench::run(),
        Mode::BenchAsr(path) => {
            let cfg = config::load(&config_path)?.resolve()?;
            let sherpa = cfg
                .sherpa
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("配置里缺少 [sherpa] 段"))?;
            asr_bench::run(sherpa, &path)
        }
        Mode::Transcribe(path) => {
            let cfg = config::load(&config_path)?.resolve()?;
            let rt = tokio::runtime::Runtime::new()?;
            if cfg.backend == config::Backend::Sherpa {
                rt.block_on(smoke::transcribe_file_local(cfg, &path))
            } else {
                rt.block_on(smoke::transcribe_file(cfg, &path))
            }
        }
        Mode::ProbeLlm(text) => {
            let cfg = config::load(&config_path)?.resolve()?;
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(smoke::probe_llm(cfg, &text))
        }
        Mode::Gui => {
            let cfg = match config::load(&config_path).and_then(|c| c.resolve()) {
                Ok(cfg) => cfg,
                Err(e) => {
                    show_error(&config_path, &e);
                    return Ok(());
                }
            };

            let rt = tokio::runtime::Runtime::new()?;
            let handle = rt.handle().clone();
            let options = eframe::NativeOptions {
                viewport: egui::ViewportBuilder::default()
                    .with_inner_size([1000.0, 600.0])
                    .with_min_inner_size([640.0, 420.0])
                    .with_position([60.0, 40.0])
                    .with_title("voicepad"),
                ..Default::default()
            };

            let path = config_path.clone();
            let result = eframe::run_native(
                "voicepad",
                options,
                Box::new(move |cc| Ok(Box::new(app::VoiceApp::new(cc, cfg, path, handle)))),
            );
            result.map_err(|e| anyhow::anyhow!("界面启动失败：{e}"))?;
            Ok(())
        }
    }
}

fn check_config(path: &Path) -> Result<()> {
    let cfg = config::load(path)?;
    let errors = cfg.validate();
    if errors.is_empty() {
        println!("配置正常：{}", path.display());
        let resolved = cfg.resolve()?;

        match resolved.backend {
            config::Backend::Minimax => {
                println!("  识别  minimax  {}", resolved.asr.url);
                let ep = &resolved.asr;
                println!(
                    "  key   {}…（{} 位）",
                    ep.api_key.chars().take(4).collect::<String>(),
                    ep.api_key.chars().count()
                );
            }
            config::Backend::Sherpa => {
                if let Some(s) = &resolved.sherpa {
                    let preset = resolved
                        .sherpa_preset
                        .clone()
                        .unwrap_or_else(|| "（未用预置）".to_owned());
                    println!(
                        "  识别  sherpa / {}（本机，{} 线程，预置 {}）",
                        s.model, s.num_threads, preset
                    );
                    if s.model == "ctc" {
                        println!("  模型   {}", s.ctc_model);
                    } else {
                        println!("  encoder  {}", s.encoder);
                        println!("  decoder  {}", s.decoder);
                        if !s.joiner.is_empty() {
                            println!("  joiner   {}", s.joiner);
                        }
                    }
                    println!("  tokens   {}", s.tokens);
                    println!("  收尾静音 {} ms", s.tail_pad_ms);
                }
            }
        }

        println!("  修订  {}", resolved.llm.url);
        let ep = &resolved.llm;
        println!(
            "  key   {}…（{} 位）",
            ep.api_key.chars().take(4).collect::<String>(),
            ep.api_key.chars().count()
        );
        Ok(())
    } else {
        for e in &errors {
            println!("- {e}");
        }
        anyhow::bail!("{} 项配置有问题", errors.len())
    }
}

fn list_devices() -> Result<()> {
    let devices = audio::capture::list_devices();
    println!("输入设备（{} 个）：", devices.len());
    for d in &devices {
        println!("  - {d}");
    }
    println!("默认输入设备：{:?}", audio::capture::default_device_name());

    let (asr_tx, _asr_rx) = tokio::sync::mpsc::unbounded_channel();
    let (ui_tx, _ui_rx) = crossbeam_channel::unbounded();
    let sink = audio::capture::Sink {
        asr_tx,
        ui_tx,
        ctx: egui::Context::default(),
    };
    let silence = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(1200));

    match audio::capture::start(None, silence, sink, None) {
        Ok(session) => {
            println!("麦克风启动成功，持续 800ms 后关闭。");
            std::thread::sleep(std::time::Duration::from_millis(800));
            session.stop();
            println!("已关闭。");
        }
        Err(e) => println!("麦克风启动失败：{e:#}"),
    }
    Ok(())
}

fn show_error(path: &Path, err: &anyhow::Error) {    eprintln!("{err:#}");
    let _ = rfd::MessageDialog::new()
        .set_title("voicepad 配置有问题")
        .set_description(format!("配置文件：{}\n\n{err:#}", path.display()))
        .set_level(rfd::MessageLevel::Error)
        .show();
}

fn print_help() {
    println!(
        "voicepad — 语音输入编辑器\n\n\
         用法：\n\
           voicepad                          打开界面\n\
           voicepad --check-config           检查配置文件\n\
           voicepad --devices                列出麦克风并试开一次\n\
           voicepad --audio-probe [秒数]     打印麦克风格式、电平和底噪\n\
           voicepad --transcribe-file <wav>  无界面跑一遍识别 + 修订\n\
           voicepad --bench                  界面性能基准\n\
           voicepad --bench-asr <wav>        本机识别延迟基准\n\
           voicepad --config <path>          指定配置文件\n"
    );
}
