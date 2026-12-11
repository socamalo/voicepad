//! 让语音识别优先。
//!
//! 识别在本进程的采集线程里跑，大模型推理会抢满所有核心，说话时就会出现
//! 识别掉字、界面卡顿。这里在启动时把本进程提到 AboveNormal，把 Ollama 的进程
//! 降到 BelowNormal，让麦克风这条链路始终有 CPU 可用。
//!
//! 只做一次，失败也不影响运行。

pub fn tune() {
    std::thread::spawn(|| {
        let script = format!(
            "$me = Get-Process -Id {pid} -ErrorAction SilentlyContinue; \
             if ($me) {{ try {{ $me.PriorityClass = 'AboveNormal' }} catch {{}} }}; \
             Get-Process -Name ollama,'ollama app' -ErrorAction SilentlyContinue | \
             ForEach-Object {{ try {{ $_.PriorityClass = 'BelowNormal' }} catch {{}} }}",
            pid = std::process::id()
        );
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output();
        match out {
            Ok(o) if o.status.success() => {
                crate::logging::info("已调整进程优先级：voicepad AboveNormal，Ollama BelowNormal");
            }
            Ok(o) => crate::logging::warn(format!(
                "调整优先级失败：{}",
                String::from_utf8_lossy(&o.stderr).trim()
            )),
            Err(e) => crate::logging::warn(format!("调整优先级失败：{e}")),
        }
    });
}
