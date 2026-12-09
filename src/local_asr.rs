//! 本机流式识别：sherpa-onnx 的 OnlineRecognizer（流式 Paraformer / Zipformer）。
//!
//! 音频按 10ms 帧喂进来，每喂一帧就能拿到最新的整段假设，
//! 界面那边直接用它替换这一段的文字，做到「边说边出字」。

use anyhow::{anyhow, Result};
use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, OnlineStream};

use crate::config::SherpaConfig;

pub struct LocalAsr {
    recognizer: OnlineRecognizer,
    stream: OnlineStream,
}

impl LocalAsr {
    pub fn new(cfg: &SherpaConfig) -> Result<Self> {
        let mut config = OnlineRecognizerConfig::default();

        match cfg.model.as_str() {
            "zipformer" => {
                config.model_config.transducer.encoder = Some(cfg.encoder.clone());
                config.model_config.transducer.decoder = Some(cfg.decoder.clone());
                config.model_config.transducer.joiner = Some(cfg.joiner.clone());
            }
            "ctc" => {
                // CTC 模型把 encoder/decoder 打包在一个 onnx 里，
                // 走 zipformer2_ctc 这条路；它不需要 encoder/decoder/joiner。
                config.model_config.zipformer2_ctc.model = Some(cfg.ctc_model.clone());
            }
            _ => {
                config.model_config.paraformer.encoder = Some(cfg.encoder.clone());
                config.model_config.paraformer.decoder = Some(cfg.decoder.clone());
            }
        }

        config.model_config.tokens = Some(cfg.tokens.clone());
        config.model_config.num_threads = cfg.num_threads.max(1);
        config.model_config.provider = Some("cpu".to_owned());
        config.decoding_method = Some("greedy_search".to_owned());
        // 分句由外面的 VAD 按滑块时长决定，这里不开端点检测。
        config.enable_endpoint = false;

        let recognizer = OnlineRecognizer::create(&config)
            .ok_or_else(|| anyhow!("sherpa-onnx 创建识别器失败，检查模型文件路径"))?;
        let stream = recognizer.create_stream();
        Ok(Self { recognizer, stream })
    }

    /// 喂一帧 16 kHz 单声道采样。
    pub fn accept(&mut self, samples: &[f32]) {
        self.stream.accept_waveform(16000, samples);
        while self.recognizer.is_ready(&self.stream) {
            self.recognizer.decode(&self.stream);
        }
    }

    /// 当前这一段的整段假设。
    pub fn partial(&self) -> String {
        self.recognizer
            .get_result(&self.stream)
            .map(|r| r.text.trim().to_owned())
            .unwrap_or_default()
    }

    /// 这一段说完了：把尾部解码完，取最终文本，然后清空准备下一段。
    /// 注意不要调用 `input_finished`——流还要继续用。
    pub fn finish(&mut self) -> String {
        self.pad_tail();
        while self.recognizer.is_ready(&self.stream) {
            self.recognizer.decode(&self.stream);
        }
        let text = self.partial();
        self.reset();
        text
    }

    /// 整段音频喂完（文件转写）：补完尾部上下文再取文本。
    pub fn finish_audio(&mut self) -> String {
        self.pad_tail();
        self.stream.input_finished();
        while self.recognizer.is_ready(&self.stream) {
            self.recognizer.decode(&self.stream);
        }
        let text = self.partial();
        self.reset();
        text
    }

    /// 流式模型最后一块需要右上下文，补 300ms 静音，否则尾部几个字会被吞掉。
    fn pad_tail(&mut self) {
        let pad = [0.0f32; 8000];
        self.stream.accept_waveform(16000, &pad);
    }

    pub fn reset(&mut self) {
        self.recognizer.reset(&self.stream);
    }
}
