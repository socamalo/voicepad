//! 采样率转换：加窗 sinc 低通 + 任意比率重采样。设备大多是 48k 或 44.1k，目标是 16k。

pub struct Resampler {
    step: f64,
    pos: f64,
    buf: Vec<f32>,
    taps: i32,
    fc: f64,
    norm: f32,
}

impl Resampler {
    /// `in_rate == out_rate` 时直接透传。
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let step = in_rate as f64 / out_rate as f64;
        let fc = 0.5_f64.min(0.5 * out_rate as f64 / in_rate as f64) * 0.94;
        let taps = 16;

        let mut norm = 0.0_f32;
        for n in -taps..=taps {
            norm += coeff(n as f64, fc) * window(n as f64, taps as f64);
        }

        Self {
            step,
            pos: taps as f64,
            buf: Vec::new(),
            taps,
            fc,
            norm: if norm.abs() < 1e-6 { 1.0 } else { norm },
        }
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if (self.step - 1.0).abs() < 1e-9 {
            return input.to_vec();
        }
        self.buf.extend_from_slice(input);
        let mut out = Vec::with_capacity((input.len() as f64 / self.step) as usize + 4);

        loop {
            let base = self.pos.floor() as isize;
            if (base + self.taps as isize) as usize >= self.buf.len() {
                break;
            }
            let mut acc = 0.0_f32;
            for n in -self.taps..=self.taps {
                let idx = base + n as isize;
                let t = self.pos - idx as f64;
                acc += self.buf[idx as usize] * coeff(t, self.fc) * window(t, self.taps as f64);
            }
            out.push(acc / self.norm);
            self.pos += self.step;
        }

        let drop = (self.pos.floor() as usize).saturating_sub(self.taps as usize + 1);
        if drop > 0 && drop <= self.buf.len() {
            self.buf.drain(..drop);
            self.pos -= drop as f64;
        }
        out
    }
}

fn coeff(t: f64, fc: f64) -> f32 {
    if t.abs() < 1e-9 {
        (2.0 * fc) as f32
    } else {
        ((2.0 * std::f64::consts::PI * fc * t).sin() / (std::f64::consts::PI * t)) as f32
    }
}

fn window(t: f64, taps: f64) -> f32 {
    let x = t / taps;
    if x.abs() >= 1.0 {
        0.0
    } else {
        (0.5 * (1.0 + (std::f64::consts::PI * x).cos())) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduces_sample_count() {
        let mut r = Resampler::new(48_000, 16_000);
        let input: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.01).sin()).collect();
        let out = r.process(&input);
        // 4800 输入应得到约 1600 输出（扣除滤波器上下沿）
        assert!(out.len() > 1500 && out.len() < 1601, "got {}", out.len());
    }

    #[test]
    fn passthrough_when_equal() {
        let mut r = Resampler::new(16_000, 16_000);
        let input = vec![0.1, 0.2, 0.3];
        assert_eq!(r.process(&input), input);
    }
}
