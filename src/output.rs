//! Writes subtitle files, and reads the app's own back.
use crate::{ass, font, has_failed, sort_segments, validate_segments, without_failures, Segment};
use anyhow::{bail, Context, Result};
use std::{fs, path::Path};

pub fn timestamp(t: f64) -> String {
    let m = (t.max(0.) * 1000.).round() as u64;
    format!(
        "{:02}:{:02}:{:02},{:03}",
        m / 3600000,
        m / 60000 % 60,
        m / 1000 % 60,
        m % 1000
    )
}
pub fn load_results(path: &Path) -> Result<Vec<Segment>> {
    if fs::metadata(path)?.len() > 32 * 1024 * 1024 {
        bail!("Results JSON exceeds 32 MiB");
    }
    let rows: Vec<Segment> =
        serde_json::from_slice(&fs::read(path)?).context("Invalid Studio results JSON")?;
    validate_segments(&rows)?;
    Ok(rows)
}
/// A blank line ends an SRT entry, so none may remain inside a subtitle.
fn srt_text(text: &str) -> String {
    text.split(['\r', '\n'])
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
/// Writes the rows in the order of their times, which edits in the table can change.
pub fn export(path: &Path, segments: &[Segment]) -> Result<()> {
    let look = font::Look::default();
    export_with(path, segments, look.font(&[], segments), &look)
}
pub fn export_with(
    path: &Path,
    segments: &[Segment],
    font: &font::Font,
    look: &font::Look,
) -> Result<()> {
    validate_segments(segments)?;
    let mut segments = segments.to_vec();
    sort_segments(&mut segments);
    let format = path.extension().unwrap_or_default();
    let format = format.to_string_lossy().to_lowercase();
    if format != "json" {
        segments.retain_mut(|row| {
            let failed = has_failed(&row.text);
            if failed {
                row.text = without_failures(&row.text);
            }
            !failed || !row.text.is_empty()
        });
    }
    let segments = &segments[..];
    let content = match format.as_str() {
        "ass" => ass::render_with(segments, font, look)?,
        "json" => serde_json::to_string_pretty(segments)?,
        "txt" => segments
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        "srt" => segments
            .iter()
            .enumerate()
            .map(|(i, s)| {
                format!(
                    "{}\n{} --> {}\n{}\n\n",
                    i + 1,
                    timestamp(s.start),
                    timestamp(s.end),
                    srt_text(&s.text)
                )
            })
            .collect(),
        _ => bail!("Choose .ass, .srt, .txt or .json"),
    };
    fs::write(path, content)?;
    Ok(())
}
