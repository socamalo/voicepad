//! 轻量日志：写到 exe 旁边的 `voicepad.log`，崩溃时把 panic 信息和调用栈也写进去。
//!
//! 只做三件事：按行追加、超过 2 MB 轮转、panic 留痕。任何写日志失败都静默忽略，
//! 日志本身不能影响程序运行。

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::OnceLock;

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// 在程序最开始调用一次：确定日志路径、轮转旧文件、装上 panic 钩子。
pub fn init() {
    let path = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("voicepad.log")))
        .unwrap_or_else(|| PathBuf::from("voicepad.log"));
    let _ = LOG_PATH.set(path);

    rotate();
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "?".to_owned());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "非字符串 panic".to_owned()
        };
        let bt = std::backtrace::Backtrace::force_capture();
        write(&format!("PANIC {loc}: {msg}\n{bt}"));
        default(info);
    }));
}

pub fn info(msg: impl AsRef<str>) {
    write(&format!("INFO  {}", msg.as_ref()));
}

pub fn warn(msg: impl AsRef<str>) {
    write(&format!("WARN  {}", msg.as_ref()));
}

pub fn error(msg: impl AsRef<str>) {
    write(&format!("ERROR {}", msg.as_ref()));
}

/// 追加一行；同时打到 stderr，命令行里能直接看到。
fn write(line: &str) {
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let text = format!("{stamp} {line}");
    eprintln!("{text}");

    let Some(path) = LOG_PATH.get() else {
        return;
    };
    let mut guard = match FILE.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    if guard.is_none() {
        *guard = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok();
    }
    if let Some(f) = guard.as_mut() {
        let _ = writeln!(f, "{text}");
        let _ = f.flush();
    }
}

/// 超过上限就把旧日志改成 `.1`，留一份就够。
fn rotate() {
    let Some(path) = LOG_PATH.get() else {
        return;
    };
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() <= MAX_BYTES {
        return;
    }
    let mut old = path.clone();
    old.set_extension("log.1");
    let _ = std::fs::rename(path, old);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_without_panicking_when_uninitialised() {
        // 没有 init 也不能炸：日志永远只是辅助。
        write("测试");
    }
}
