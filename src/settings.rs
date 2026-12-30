//! What the user can set, and the names of the models.
use crate::packaged;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

pub const MODEL: &str = "muscgab/manga-ocr-base-CPT";
pub const PADDLE_MODEL: &str = "PaddlePaddle/PaddleOCR-VL-1.6";
pub const PADDLE_MANGA_MODEL: &str = "sorryhyun/paddleocr-vl-1.8-manga-ft";
pub const HAYAI_MODEL: &str = "JustANormalTinkerer/hayai-ocr-v2.7-supernova";
pub fn model_label(id: &str) -> &str {
    match id {
        MODEL => "Manga OCR CPT v2",
        PADDLE_MODEL => "PaddleOCR-VL 1.6",
        PADDLE_MANGA_MODEL => "PaddleOCR-VL 1.8 만화용",
        HAYAI_MODEL => "Hayai OCR v2.7",
        other => other,
    }
}
fn is_false(v: &bool) -> bool {
    !v
}
fn is_true(value: &bool) -> bool {
    *value
}
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Settings {
    pub model: String,
    pub vl_python: String,
    pub vl_max_pixels: u32,
    pub vl_max_tokens: u32,
    /// Not for CPT, which decides by itself. Omitted while off so existing OCR cache keys stay valid.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub detect_text: bool,
    /// White text with a colored outline only. Omitted while off, like `detect_text`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub outlined_only: bool,
    pub python: String,
    pub worker: String,
    pub ffmpeg: String,
    pub ffprobe: String,
    pub device: String,
    pub revision: String,
    pub fps: u32,
    pub upscale: bool,
    pub gray: bool,
    pub contrast: f32,
    pub sharpen: bool,
    pub fast: bool,
    #[serde(skip_serializing_if = "is_true")]
    pub merge_similar: bool,
    /// Do not read the pictures between two that show the same subtitle, see `skim`.
    #[serde(skip_serializing_if = "is_true")]
    pub skip_same: bool,
    /// Move the times of subtitles to when they really appear and go away.
    #[serde(skip_serializing_if = "is_true")]
    pub fit_times: bool,
    /// Read letter and outline colours from the picture.
    #[serde(skip_serializing_if = "is_true")]
    pub colors: bool,
    /// Mark subtitles that may be scenery read as text.
    #[serde(skip_serializing_if = "is_false")]
    pub doubts: bool,
    /// Delete the full-size pictures once a video is done.
    #[serde(skip_serializing_if = "is_true")]
    pub drop_frames: bool,
}
impl Settings {
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self> {
        Ok(serde_json::from_slice(
            bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes),
        )?)
    }
    /// The stored settings, or the usual ones without a file. A file with a slip in it is an
    /// error, so that nobody works with other settings than they think.
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Self::from_json_bytes(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    /// Stores the settings. A file that has a slip in it is kept under another name.
    pub fn save(&self, path: &Path) -> Result<()> {
        match fs::read(path) {
            Ok(bytes) if Self::from_json_bytes(&bytes).is_err() => {
                fs::rename(path, path.with_extension("bak"))?;
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e).context("기존 설정 파일을 읽지 못해 덮어쓰지 않았습니다");
            }
            _ => {}
        }
        // Never leaves half a file behind.
        let draft = path.with_extension("tmp");
        fs::write(&draft, serde_json::to_vec_pretty(self)?)?;
        fs::rename(draft, path)?;
        Ok(())
    }
    /// Whether the model shares Paddle's Python environment and choice of text detection.
    pub fn beside_paddle(&self) -> bool {
        self.is_paddle() || self.model == HAYAI_MODEL
    }
    pub fn is_paddle(&self) -> bool {
        [PADDLE_MODEL, PADDLE_MANGA_MODEL].contains(&self.model.as_str())
    }
    /// Whether the worker uses one tested version, whatever `revision` says.
    pub fn pinned(&self) -> bool {
        [PADDLE_MANGA_MODEL, HAYAI_MODEL].contains(&self.model.as_str())
    }
    pub fn python_executable(&self) -> &str {
        if self.beside_paddle() {
            &self.vl_python
        } else {
            &self.python
        }
    }
    /// The part of the settings that belongs in the OCR cache key. Preprocessing is already in
    /// the crop's hash; model, device and limits are in the worker's identity. Anything else,
    /// such as the frame rate, must not invalidate expensive OCR.
    pub fn ocr_cache_settings(&self) -> String {
        serde_json::json!({"python":self.python_executable(),"worker":self.worker}).to_string()
    }
    /// Whether the model gets to see something else than the picture itself.
    pub(crate) fn changes_pictures(&self) -> bool {
        self.upscale || self.gray || self.contrast != 0. || self.sharpen
    }
    /// The key used before, still read so that results from earlier runs are not lost.
    pub(crate) fn old_ocr_cache_settings(&self) -> String {
        let mut s = self.clone();
        s.merge_similar = true;
        s.skip_same = true;
        s.fit_times = true;
        s.colors = true;
        s.doubts = false;
        s.drop_frames = true;
        serde_json::to_string(&s).expect("settings serialization")
    }
    pub fn worker_signature(&self) -> String {
        serde_json::json!({"model":self.model,"python":self.python_executable(),"worker":self.worker,"device":self.device,"revision":self.revision,"pixels":self.vl_max_pixels,"tokens":self.vl_max_tokens,"detect":self.detect_text,"outlined":self.outlined_only}).to_string()
    }
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            model: MODEL.into(),
            vl_python: ".venv-vl/Scripts/python.exe".into(),
            vl_max_pixels: 1003520,
            vl_max_tokens: 512,
            detect_text: false,
            outlined_only: false,
            python: if packaged() || Path::new(".venv/Scripts/python.exe").exists() {
                ".venv/Scripts/python.exe".into()
            } else {
                "python".into()
            },
            worker: "worker/ocr_worker.py".into(),
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
            device: "auto".into(),
            revision: "main".into(),
            fps: 3,
            upscale: false,
            gray: false,
            contrast: 0.,
            sharpen: false,
            fast: false,
            merge_similar: true,
            skip_same: true,
            fit_times: true,
            colors: true,
            doubts: false,
            drop_frames: true,
        }
    }
}
