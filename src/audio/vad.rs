//! 语音活动检测与分段：逐 10ms 帧判断人声，切出「上传块」和「段」。

use crate::defaults::*;

#[derive(Debug, Clone)]
pub enum AudioEvent {
    /// 一段开始（已经确认是人声）。
    Started { seg: u64 },
    /// 可以立即上传的一小块音频。
    Chunk { seg: u64, samples: Vec<f32> },
    /// 这一段说完了，附带整段音频。
    SegmentEnd { seg: u64, samples: Vec<f32> },
}

struct Seg {
    id: u64,
    samples: Vec<f32>,
    chunk: Vec<f32>,
    chunk_ms: u32,
    /// 当前这一小块里有多少毫秒是人声；没有就不上传。
    chunk_speech_ms: u32,
    silence_ms: u32,
    speech_ms: u32,
    total_ms: u32,
}

/// 开始判断前先听一小段环境声，拿它当底噪基准。
const CALIBRATION_MS: u32 = 250;

pub struct Segmenter {
    silence_commit_ms: u32,
    next_id: u64,
    noise_db: f32,
    speech_run_ms: u32,
    pre_roll: Vec<f32>,
    seg: Option<Seg>,
    first_chunk: bool,
    /// VAD 用的语音频带滤波器：去掉 200 Hz 以下的隆隆声和 3.8 kHz 以上的嘶声。
    hp: Biquad,
    lp: Biquad,
    /// 30ms 能量平滑，避免单个 10ms 帧的抖动把轻声说话切碎。
    env_power: f32,
    calibrated: bool,
    calib: Vec<f32>,
}

impl Segmenter {
    pub fn new(silence_commit_s: f32) -> Self {
        Self {
            silence_commit_ms: (silence_commit_s.clamp(SILENCE_MIN_S, SILENCE_MAX_S) * 1000.0) as u32,
            next_id: 1,
            noise_db: -60.0,
            speech_run_ms: 0,
            pre_roll: Vec::new(),
            seg: None,
            first_chunk: true,
            hp: Biquad::highpass(SAMPLE_RATE as f32, 200.0),
            lp: Biquad::lowpass(SAMPLE_RATE as f32, 3800.0),
            env_power: 0.0,
            calibrated: false,
            calib: Vec::new(),
        }
    }

    /// 当前帧在语音频带里的电平（dBFS）。返回 (原始帧电平, 平滑后电平)：
    /// 原始值用来判断一段是否结束（不拖尾）；平滑值用来判断一句话是否开始
    /// （快起慢落，把音节之间 10ms 的抖动接起来）。
    fn level_db(&mut self, frame: &[f32]) -> (f32, f32) {
        if frame.is_empty() {
            return (-90.0, self.smooth_db());
        }
        let mut sum = 0.0f64;
        for &s in frame {
            let v = self.lp.process(self.hp.process(s));
            sum += (v as f64) * (v as f64);
        }
        let power = (sum / frame.len() as f64) as f32;
        let raw = db_of(power);
        let alpha = if power > self.env_power { 0.55 } else { 0.65 };
        self.env_power = self.env_power * (1.0 - alpha) + power * alpha;
        (raw, self.smooth_db())
    }

    fn smooth_db(&self) -> f32 {
        db_of(self.env_power)
    }

    pub fn set_silence_commit(&mut self, s: f32) {
        self.silence_commit_ms = (s.clamp(SILENCE_MIN_S, SILENCE_MAX_S) * 1000.0) as u32;
    }

    pub fn push_frame(&mut self, frame: &[f32], out: &mut Vec<AudioEvent>) {
        let (raw_db, smooth_db) = self.level_db(frame);

        if !self.calibrated {
            // 前 250ms 只测底噪，不开段；预录照常攒着，开口不会被吞。
            if self.seg.is_none() {
                self.pre_roll.extend_from_slice(frame);
                let cap = SAMPLE_RATE as usize / 2;
                if self.pre_roll.len() > cap {
                    let drop = self.pre_roll.len() - cap;
                    self.pre_roll.drain(..drop);
                }
            }
            self.calib.push(smooth_db);
            if self.calib.len() >= (CALIBRATION_MS / FRAME_MS) as usize {
                self.calib.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                self.noise_db = self.calib[self.calib.len() / 2].clamp(-90.0, -30.0);
                self.calib.clear();
                self.calibrated = true;
            }
            return;
        }

        let threshold = (self.noise_db + VAD_MARGIN_DB).max(VAD_FLOOR_DB);
        // 段内用原始帧判断是否还有声音，避免平滑尾巴把静音拖长。
        let speech = raw_db > threshold;
        let start_speech = smooth_db > threshold;

        if !start_speech {
            // 只在静音时更新底噪；往下跟快一点（刚开口/刚校准偏高时迅速回落），
            // 往上跟慢一点，避免被偶发噪音带跑。
            let alpha = if smooth_db < self.noise_db { 0.15 } else { 0.03 };
            self.noise_db = (self.noise_db * (1.0 - alpha) + smooth_db * alpha).clamp(-90.0, -30.0);
        }

        if self.seg.is_none() {
            self.pre_roll.extend_from_slice(frame);
            let cap = SAMPLE_RATE as usize / 2; // 500ms 预录
            if self.pre_roll.len() > cap {
                let drop = self.pre_roll.len() - cap;
                self.pre_roll.drain(..drop);
            }

            if start_speech {
                self.speech_run_ms += FRAME_MS;
            } else {
                self.speech_run_ms = 0;
            }

            if self.speech_run_ms >= SPEECH_MIN_MS {
                let id = self.next_id;
                self.next_id += 1;
                let samples = std::mem::take(&mut self.pre_roll);
                let chunk_ms = (samples.len() as u32) * 1000 / SAMPLE_RATE;
                self.seg = Some(Seg {
                    id,
                    samples: samples.clone(),
                    chunk: samples,
                    chunk_ms,
                    chunk_speech_ms: self.speech_run_ms,
                    silence_ms: 0,
                    speech_ms: self.speech_run_ms,
                    total_ms: chunk_ms,
                });
                self.speech_run_ms = 0;
                self.first_chunk = true;
                out.push(AudioEvent::Started { seg: id });
            }
            return;
        }

        let seg = self.seg.as_mut().expect("checked above");
        seg.samples.extend_from_slice(frame);
        seg.chunk.extend_from_slice(frame);
        seg.chunk_ms += FRAME_MS;
        seg.total_ms += FRAME_MS;

        if speech {
            seg.silence_ms = 0;
            seg.speech_ms += FRAME_MS;
            seg.chunk_speech_ms += FRAME_MS;
        } else {
            seg.silence_ms += FRAME_MS;
        }

        let max_chunk_ms = if self.first_chunk {
            (FIRST_CHUNK_S * 1000.0) as u32
        } else {
            (CHUNK_MAX_S * 1000.0) as u32
        };

        // 只有含人声的小块才值得上传；纯静音攒着就是白发请求。
        let cut = (seg.silence_ms >= CHUNK_GAP_MS || seg.chunk_ms >= max_chunk_ms)
            && seg.chunk_speech_ms > 0;
        if cut {
            out.push(AudioEvent::Chunk {
                seg: seg.id,
                samples: std::mem::take(&mut seg.chunk),
            });
            seg.chunk_ms = 0;
            seg.chunk_speech_ms = 0;
            self.first_chunk = false;
        } else if seg.chunk_speech_ms == 0 && seg.chunk_ms >= 1000 {
            // 一段长停顿里攒下的静音直接丢掉
            seg.chunk.clear();
            seg.chunk_ms = 0;
        }

        let commit = seg.silence_ms >= self.silence_commit_ms
            || seg.total_ms >= (MAX_SEGMENT_S * 1000.0) as u32;

        if commit {
            let seg = self.seg.take().expect("checked above");
            let mut seg = seg;
            if !seg.chunk.is_empty() && seg.chunk_speech_ms > 0 {
                out.push(AudioEvent::Chunk {
                    seg: seg.id,
                    samples: std::mem::take(&mut seg.chunk),
                });
            }
            let mut samples = seg.samples;
            let trim_ms = seg.silence_ms.saturating_sub(TAIL_PAD_MS);
            let trim = trim_ms as usize * (SAMPLE_RATE as usize / 1000);
            if trim > 0 && samples.len() > trim {
                samples.truncate(samples.len() - trim);
            }
            out.push(AudioEvent::SegmentEnd {
                seg: seg.id,
                samples,
            });
            self.first_chunk = true;
            self.speech_run_ms = 0;
        }
    }

    /// 静音按钮按下时调用：把当前这段收尾。
    pub fn flush(&mut self, out: &mut Vec<AudioEvent>) {
        self.pre_roll.clear();
        self.speech_run_ms = 0;
        if let Some(seg) = self.seg.take() {
            let mut seg = seg;
            if !seg.chunk.is_empty() && seg.chunk_speech_ms > 0 {
                out.push(AudioEvent::Chunk {
                    seg: seg.id,
                    samples: std::mem::take(&mut seg.chunk),
                });
            }
            if seg.speech_ms > 0 {
                // 收尾时同样切掉尾巴上的长静音，别把整段空白送出去。
                let mut samples = seg.samples;
                let trim_ms = seg.silence_ms.saturating_sub(TAIL_PAD_MS);
                let trim = trim_ms as usize * (SAMPLE_RATE as usize / 1000);
                if trim > 0 && samples.len() > trim {
                    samples.truncate(samples.len() - trim);
                }
                out.push(AudioEvent::SegmentEnd {
                    seg: seg.id,
                    samples,
                });
            }
        }
    }
}

fn db_of(power: f32) -> f32 {
    if power <= 1e-12 {
        -120.0
    } else {
        10.0 * power.log10()
    }
}

/// RBJ 二阶滤波，只用于 VAD 的能量估计，不改变送给识别的原始音频。
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn new(fs: f32, f0: f32, q: f32, highpass: bool) -> Self {
        let w0 = 2.0 * std::f32::consts::PI * f0 / fs;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let (b0, b1, b2) = if highpass {
            ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0)
        } else {
            ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0)
        };
        let a0 = 1.0 + alpha;
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }
    fn highpass(fs: f32, f0: f32) -> Self {
        Self::new(fs, f0, 0.707, true)
    }
    fn lowpass(fs: f32, f0: f32) -> Self {
        Self::new(fs, f0, 0.707, false)
    }
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (i as f32 * 0.39).sin())
            .collect()
    }

    fn silence(n: usize) -> Vec<f32> {
        vec![0.0; n]
    }

    #[test]
    fn emits_started_chunk_and_end() {
        let mut s = Segmenter::new(1.2);
        let mut events = Vec::new();

        for _ in 0..20 {
            s.push_frame(&silence(FRAME_LEN), &mut events);
        }
        for _ in 0..100 {
            s.push_frame(&tone(FRAME_LEN, 0.4), &mut events);
        }
        for _ in 0..200 {
            s.push_frame(&silence(FRAME_LEN), &mut events);
        }

        assert!(events.iter().any(|e| matches!(e, AudioEvent::Started { .. })));
        assert!(
            events
                .iter()
                .filter(|e| matches!(e, AudioEvent::Chunk { .. }))
                .count()
                >= 2
        );
        let end = events
            .iter()
            .find_map(|e| match e {
                AudioEvent::SegmentEnd { samples, .. } => Some(samples.len()),
                _ => None,
            })
            .expect("segment end");
        // 段长应接近 1 秒人声 + 250ms 尾巴
        let secs = end as f32 / SAMPLE_RATE as f32;
        assert!(secs > 1.0 && secs < 1.7, "segment {secs}s");
    }

    #[test]
    fn hears_quiet_voice_over_low_rumble() {
        let mut s = Segmenter::new(1.0);
        let mut events = Vec::new();
        let dt = 1.0 / SAMPLE_RATE as f32;
        let mut t = 0.0f32;
        // 先听 300ms 低频隆隆声当底噪。
        for _ in 0..30 {
            let frame: Vec<f32> = (0..FRAME_LEN)
                .map(|_| {
                    let v = 0.005 * (2.0 * std::f32::consts::PI * 60.0 * t).sin();
                    t += dt;
                    v
                })
                .collect();
            s.push_frame(&frame, &mut events);
        }
        // 再叠一个约 -55 dBFS 的轻声（1 kHz），人耳能听见。
        for _ in 0..80 {
            let frame: Vec<f32> = (0..FRAME_LEN)
                .map(|_| {
                    let v = 0.005 * (2.0 * std::f32::consts::PI * 60.0 * t).sin()
                        + 0.0025 * (2.0 * std::f32::consts::PI * 1000.0 * t).sin();
                    t += dt;
                    v
                })
                .collect();
            s.push_frame(&frame, &mut events);
        }
        assert!(
            events.iter().any(|e| matches!(e, AudioEvent::Started { .. })),
            "轻声被人声频带外的低频隆隆声盖住了：{events:?}"
        );
    }

    #[test]
    fn ignores_steady_low_noise() {
        let mut s = Segmenter::new(1.0);
        let mut events = Vec::new();
        let mut seed = 12345u32;
        for _ in 0..300 {
            let frame: Vec<f32> = (0..FRAME_LEN)
                .map(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let white = (seed >> 8) as f32 / 16_777_216.0 - 0.5;
                    white * 0.002
                })
                .collect();
            s.push_frame(&frame, &mut events);
        }
        assert!(events.is_empty(), "稳态底噪误起段：{events:?}");
    }

    #[test]
    fn stays_quiet_without_speech() {
        let mut s = Segmenter::new(1.2);
        let mut events = Vec::new();
        for _ in 0..300 {
            s.push_frame(&silence(FRAME_LEN), &mut events);
        }
        assert!(events.is_empty());
    }

    #[test]
    fn long_pause_does_not_upload_silence_chunks() {
        let mut s = Segmenter::new(15.0);
        let mut events = Vec::new();

        for _ in 0..30 {
            s.push_frame(&silence(FRAME_LEN), &mut events);
        }
        for _ in 0..100 {
            s.push_frame(&tone(FRAME_LEN, 0.4), &mut events);
        }

        events.clear();
        // 说完之后 5 秒静音，滑块在 15 秒，不会定稿
        for _ in 0..500 {
            s.push_frame(&silence(FRAME_LEN), &mut events);
        }

        let chunks = events
            .iter()
            .filter(|e| matches!(e, AudioEvent::Chunk { .. }))
            .count();
        assert!(chunks <= 1, "长停顿里不应持续上传空白块，实际 {chunks} 个");
    }

    #[test]
    fn flush_trims_trailing_silence() {
        let mut s = Segmenter::new(15.0);
        let mut events = Vec::new();

        for _ in 0..30 {
            s.push_frame(&silence(FRAME_LEN), &mut events);
        }
        for _ in 0..100 {
            s.push_frame(&tone(FRAME_LEN, 0.4), &mut events);
        }
        for _ in 0..500 {
            s.push_frame(&silence(FRAME_LEN), &mut events);
        }

        events.clear();
        s.flush(&mut events);

        let len = events
            .iter()
            .find_map(|e| match e {
                AudioEvent::SegmentEnd { samples, .. } => Some(samples.len()),
                _ => None,
            })
            .expect("segment end");
        let secs = len as f32 / SAMPLE_RATE as f32;
        assert!(secs > 1.0 && secs < 1.7, "静音应收尾切掉，实际 {secs}s");
    }
}
