//! One subtitle, and what stands in for text that could not be read.
use crate::{color, doubt, output::timestamp, temporal, translate, SubtitleLane};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Stands for text the model could not finish reading, alone or as a line among others
/// (worker/detector.py). It is there to be corrected and never gets into a subtitle file.
pub const FAILED_TEXT: &str = "[인식 실패]";
pub(crate) fn failed_line(line: &str) -> bool {
    line.trim() == FAILED_TEXT
}
pub fn has_failed(text: &str) -> bool {
    text.lines().any(failed_line)
}
pub fn without_failures(text: &str) -> String {
    let lines: Vec<_> = text.lines().filter(|l| !failed_line(l)).collect();
    lines.join("\n").trim().into()
}
pub fn sort_segments(rows: &mut [Segment]) {
    rows.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.lane.cmp(&b.lane)));
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Segment {
    #[serde(default)]
    pub lane: SubtitleLane,
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub model: String,
    pub revision: String,
    pub review: bool,
    pub frame: PathBuf,
    pub crop: PathBuf,
    pub elapsed_ms: f64,
    pub confidence: Option<f32>,
    pub observations: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<temporal::TextVariant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_kind: Option<String>,
    #[serde(default)]
    pub edited: bool,
    /// None is the usual white with a black outline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<color::TextColors>,
    /// Words in other colours. One that no longer occurs in the text has no effect.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accents: Vec<color::Accent>,
    /// Why this may be scenery read as text, if that was checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doubt: Option<doubt::Doubt>,
    /// What it said before it was translated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<translate::Original>,
}
/// A frame the model could not finish reading. Its row says so.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkippedFrame {
    pub lane: SubtitleLane,
    pub time: f64,
}
/// Tells the user which moments to check; empty when nothing was skipped.
pub fn skipped_notice(skipped: &[SkippedFrame]) -> String {
    const SHOWN: usize = 10;
    if skipped.is_empty() {
        return String::new();
    }
    let mut times: Vec<_> = skipped
        .iter()
        .take(SHOWN)
        .map(|f| match f.lane {
            SubtitleLane::Single => timestamp(f.time),
            lane => format!("{} {}", lane.label(), timestamp(f.time)),
        })
        .collect();
    if skipped.len() > SHOWN {
        times.push(format!("외 {}장", skipped.len() - SHOWN));
    }
    format!("출력 길이 상한에 걸린 {}장은 다 읽지 못했습니다. 확인할 시각: {}. 표와 JSON에는 ‘{FAILED_TEXT}’로 남고 ASS·SRT·TXT에는 들어가지 않습니다. 영역을 줄이거나 Paddle의 출력 상한을 올리면 다시 읽을 수 있습니다.", skipped.len(), times.join(" / "))
}
pub fn validate_segments(segments: &[Segment]) -> Result<()> {
    for s in segments {
        if !s.start.is_finite() || !s.end.is_finite() || s.start < 0. || s.end <= s.start {
            bail!("Invalid subtitle time range");
        }
    }
    Ok(())
}
