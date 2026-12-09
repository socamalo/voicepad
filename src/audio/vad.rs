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

pub struct Segmenter {
    silence_commit_ms: u32,
    next_id: u64,
    noise_db: f32,
    speech_run_ms: u32,
    pre_roll: Vec<f32>,
    seg: Option<Seg>,
    first_chunk: bool,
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
        }
    }

    pub fn set_silence_commit(&mut self, s: f32) {
        self.silence_commit_ms = (s.clamp(SILENCE_MIN_S, SILENCE_MAX_S) * 1000.0) as u32;
    }

    pub fn push_frame(&mut self, frame: &[f32], out: &mut Vec<AudioEvent>) {
        let db = rms_db(frame);
        let speech = db > (self.noise_db + VAD_MARGIN_DB).max(VAD_FLOOR_DB);

        if !speech {
            // 只在静音时更新底噪，收敛慢一点避免被偶发噪音带跑
            self.noise_db = (self.noise_db * 0.95 + db * 0.05).clamp(-90.0, -30.0);
        }

        if self.seg.is_none() {
            self.pre_roll.extend_from_slice(frame);
            let cap = SAMPLE_RATE as usize / 2; // 500ms 预录
            if self.pre_roll.len() > cap {
                let drop = self.pre_roll.len() - cap;
                self.pre_roll.drain(..drop);
            }

            if speech {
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

fn rms_db(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return -90.0;
    }
    let sum: f32 = frame.iter().map(|s| s * s).sum();
    let rms = (sum / frame.len() as f32).sqrt();
    if rms <= 1e-6 {
        -90.0
    } else {
        20.0 * rms.log10()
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
