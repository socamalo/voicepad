//! 让语音识别优先。
//!
//! 识别在本进程的采集线程里跑，大模型推理会抢满所有核心，说话时就会出现
//! 识别掉字、界面卡顿。启动时把本进程提到 AboveNormal，把 Ollama 的进程
//! 降到 BelowNormal，让麦克风这条链路始终有 CPU 可用。
//!
//! 直接调 Win32 接口，不起子进程——用 `Command::new("powershell")` 会闪一个黑窗。

/// 调整不了也无所谓，绝不影响主流程。
pub fn tune() {
    #[cfg(windows)]
    imp::tune();
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, OpenProcess,
        PROCESS_SET_INFORMATION, SetPriorityClass,
    };

    const TARGETS: [&str; 2] = ["ollama.exe", "ollama app.exe"];

    pub fn tune() {
        // SAFETY: 只调用 Win32 的优先级与进程枚举接口，句柄都成对关闭。
        unsafe {
            SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);

            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                crate::logging::warn("枚举进程失败，跳过调整 Ollama 优先级");
                return;
            }

            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut lowered = 0usize;

            let mut ok = Process32FirstW(snap, &mut entry);
            while ok != 0 {
                let name = exe_name(&entry.szExeFile);
                if TARGETS.iter().any(|t| name.eq_ignore_ascii_case(t)) {
                    let h = OpenProcess(PROCESS_SET_INFORMATION, 0, entry.th32ProcessID);
                    if !h.is_null() {
                        if SetPriorityClass(h, BELOW_NORMAL_PRIORITY_CLASS) != 0 {
                            lowered += 1;
                        }
                        CloseHandle(h);
                    }
                }
                ok = Process32NextW(snap, &mut entry);
            }
            CloseHandle(snap);

            crate::logging::info(format!(
                "已调整进程优先级：voicepad AboveNormal，Ollama 降为 BelowNormal（{lowered} 个）"
            ));
        }
    }

    fn exe_name(raw: &[u16; 260]) -> String {
        let len = raw.iter().position(|c| *c == 0).unwrap_or(raw.len());
        String::from_utf16_lossy(&raw[..len])
    }
}
