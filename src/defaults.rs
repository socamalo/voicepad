//! 程序内置的调参常量。用户不需要改这些。

/// 识别语言提示（BCP-47）。留空则让服务端自动识别中英混合。
pub const LANGUAGE: &str = "zh";
/// LLM 思考深度。修订要快，用 low。
pub const REASONING_EFFORT: &str = "low";
pub const TEMPERATURE: f32 = 0.2;

pub const SAMPLE_RATE: u32 = 16_000;
pub const FRAME_MS: u32 = 10;
pub const FRAME_LEN: usize = (SAMPLE_RATE as usize) / (1000 / FRAME_MS as usize);

/// 开口多久才认为进入一段（避免咳嗽、敲键盘起段）。
/// 预录 500ms 会把这 180ms 之前的开头也带上，所以不影响句首。
pub const SPEECH_MIN_MS: u32 = 180;
/// 分块切点：微停顿达到这个长度就切一块上传。
pub const CHUNK_GAP_MS: u32 = 150;
/// 连说不停时，单块最长秒数。
pub const CHUNK_MAX_S: f32 = 2.5;
/// 第一块更短，让首字尽快上屏。
pub const FIRST_CHUNK_S: f32 = 0.4;
/// 定稿前是否对整段再做一次完整识别。开启会多等 1-2 秒。
pub const FINAL_FULL_PASS: bool = false;
/// 单段最长秒数，超过强制定稿。
pub const MAX_SEGMENT_S: f32 = 45.0;
/// 段尾保留的静音长度，避免吞掉尾音。
pub const TAIL_PAD_MS: u32 = 250;
/// 送给 LLM 的前文字数。
///
/// 前文每段都要重新算一遍（内容每段都变，缓存用不上），纯 CPU 上 1.5b 的
/// 提示词处理约 100–140 token/s，2000 字前文 ≈ 1300 token ≈ 13 秒首字。
/// 只要够判断指代和专有名词就够，200 字折合 ≈ 1.5–2 秒首字。
pub const CONTEXT_CHARS: usize = 200;
/// 上一段最多送审字数。
pub const PREV_MAX_CHARS: usize = 2000;
/// 段与段之间的分隔。
pub const SEPARATOR: &str = "\n";

pub const SILENCE_DEFAULT_S: f32 = 1.2;
pub const SILENCE_MIN_S: f32 = 0.5;
pub const SILENCE_MAX_S: f32 = 15.0;

pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const WARN_FILE_BYTES: u64 = 200 * 1024;

/// VAD：高于自适应底噪多少 dB 算人声。
/// 人耳在 3–5 dB 信噪比下就能听出轻声说话，这里取 4 dB；
/// 噪声底按语音频带（200–3800 Hz）估计，低频环境噪声不会抬高门槛。
pub const VAD_MARGIN_DB: f32 = 4.0;
/// 绝对下限，低于这个能量一律当静音。轻声/远场说话可以低到 -65 dBFS。
pub const VAD_FLOOR_DB: f32 = -72.0;

/// 修订结果与原文长度相差过大时的兜底阈值。
pub const LLM_MAX_GROWTH: f32 = 3.0;
pub const LLM_MIN_SHRINK_DIV: usize = 8;
pub const LLM_MIN_SHRINK_RAW_CHARS: usize = 40;

/// 刚被修订改动过的字符，底色淡出时长（秒）。
pub const CHANGE_FADE_S: f64 = 0.28;
