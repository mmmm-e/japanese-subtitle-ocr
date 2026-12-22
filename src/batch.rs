use crate::{
    check, export, key, pipeline_tracks, probe, sample, OcrBackend, RegionTrack, Settings,
};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    #[default]
    Ass,
    Srt,
    Txt,
    Json,
}
impl Format {
    pub const ALL: [Self; 4] = [Self::Ass, Self::Srt, Self::Txt, Self::Json];
    pub fn extension(self) -> &'static str {
        match self {
            Self::Ass => "ass",
            Self::Srt => "srt",
            Self::Txt => "txt",
            Self::Json => "json",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Ass => "ASS · 좌우 위치 포함",
            Self::Srt => "SRT · 시간 포함",
            Self::Txt => "TXT · 글만",
            Self::Json => "JSON · 검토용",
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub input: PathBuf,
    pub output: PathBuf,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub input_root: PathBuf,
    pub output_root: PathBuf,
    pub format: Format,
    pub items: Vec<Item>,
}
#[derive(Clone)]
pub struct Request {
    pub plan: Plan,
    pub settings: Settings,
    pub tracks: Vec<RegionTrack>,
    pub skip_existing: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Probing,
    Sampling,
    Loading,
    Recognizing,
    Saving,
}
impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Probing => "영상 정보 확인",
            Self::Sampling => "프레임 준비",
            Self::Loading => "OCR 모델 준비",
            Self::Recognizing => "자막 인식",
            Self::Saving => "자막 저장",
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    #[default]
    Pending,
    Saved {
        segments: usize,
        seconds: f64,
    },
    Skipped,
    Failed {
        error: String,
    },
}
impl Outcome {
    pub fn label(&self) -> String {
        match self {
            Self::Pending => "대기".into(),
            Self::Saved { segments, seconds } => {
                format!("저장 완료 · {segments}개 · {seconds:.1}초")
            }
            Self::Skipped => "기존 자막 건너뜀".into(),
            Self::Failed { .. } => "실패 · 상세 확인".into(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub plan: Plan,
    pub outcomes: Vec<Outcome>,
    pub stopped: bool,
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fatal_error: Option<String>,
}
impl Report {
    pub fn saved(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|s| matches!(s, Outcome::Saved { .. }))
            .count()
    }
    pub fn skipped(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|s| matches!(s, Outcome::Skipped))
            .count()
    }
    pub fn failed(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|s| matches!(s, Outcome::Failed { .. }))
            .count()
    }
}
#[derive(Clone)]
pub enum Event {
    Started(usize),
    Progress {
        index: usize,
        phase: Phase,
        fraction: Option<f32>,
    },
    Finished {
        index: usize,
        outcome: Outcome,
    },
    Complete(Report),
}
fn video(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "mp4" | "mkv" | "mov" | "avi" | "webm" | "m4v" | "wmv" | "ts" | "mts" | "m2ts"
        )
    })
}
fn reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}
fn path_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}
/// Do not follow directory links/junctions: a queue must stay inside its selected root.
pub fn scan(input: &Path, output: &Path, format: Format, cancel: &AtomicBool) -> Result<Plan> {
    check(cancel)?;
    let input_root = fs::canonicalize(input).context("입력 폴더를 열 수 없습니다.")?;
    if !input_root.is_dir() {
        bail!("입력 경로가 폴더가 아닙니다.");
    }
    fs::create_dir_all(output).context("출력 폴더를 만들 수 없습니다.")?;
    let output_root = fs::canonicalize(output)?;
    if input_root == output_root {
        bail!("입력 폴더와 다른 출력 폴더를 선택하세요.");
    }
    let exclude_output = output_root.starts_with(&input_root);
    let mut folders = vec![input_root.clone()];
    let mut videos = Vec::new();
    while let Some(folder) = folders.pop() {
        check(cancel)?;
        for entry in fs::read_dir(&folder)
            .with_context(|| format!("폴더를 읽을 수 없습니다: {}", folder.display()))?
        {
            check(cancel)?;
            let path = entry?.path();
            let meta = fs::symlink_metadata(&path)?;
            if reparse(&meta) {
                continue;
            }
            if exclude_output && path.starts_with(&output_root) {
                continue;
            }
            if meta.is_dir() {
                folders.push(path);
            } else if meta.is_file() && video(&path) {
                videos.push(path);
            }
        }
    }
    videos.sort_by_key(|p| path_key(p));
    let mut counts = HashMap::new();
    for path in &videos {
        let relative = path.strip_prefix(&input_root)?;
        *counts
            .entry(path_key(&relative.with_extension(format.extension())))
            .or_insert(0usize) += 1;
    }
    // Reserve ordinary names first so extension-disambiguation cannot overwrite another title.
    let mut used: HashSet<_> = counts
        .iter()
        .filter(|(_, count)| **count == 1)
        .map(|(path, _)| path.clone())
        .collect();
    let mut items = Vec::new();
    for path in videos {
        let relative = path.strip_prefix(&input_root)?;
        let mut target = relative.with_extension(format.extension());
        if counts[&path_key(&target)] > 1 {
            let file = relative
                .file_name()
                .context("영상 파일명이 없습니다.")?
                .to_string_lossy();
            target = relative.with_file_name(format!("{file}.{}", format.extension()));
            if !used.insert(path_key(&target)) {
                let digest = key(relative.to_string_lossy().as_bytes());
                let mut sequence = 0u32;
                loop {
                    target = relative.with_file_name(format!(
                        "{file}-{}-{sequence}.{}",
                        &digest[..12],
                        format.extension()
                    ));
                    if used.insert(path_key(&target)) {
                        break;
                    }
                    sequence += 1;
                }
            }
        }
        items.push(Item {
            input: path,
            output: output_root.join(target),
        });
    }
    Ok(Plan {
        input_root,
        output_root,
        format,
        items,
    })
}
/// Verify each output directory after creation so a junction cannot redirect a write.
fn output_parent(plan: &Plan, path: &Path) -> Result<PathBuf> {
    let relative = path
        .strip_prefix(&plan.output_root)
        .context("출력 경로가 지정 폴더 밖입니다.")?;
    if relative
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        bail!("잘못된 출력 경로입니다.");
    }
    let parent = path.parent().context("출력 폴더가 없습니다.")?;
    fs::create_dir_all(parent)?;
    let actual = fs::canonicalize(parent)?;
    if !actual.starts_with(&plan.output_root) {
        bail!("출력 폴더 연결이 지정 폴더 밖을 가리킵니다.");
    }
    Ok(parent.into())
}
fn save(plan: &Plan, path: &Path, rows: &[crate::Segment], skip_existing: bool) -> Result<bool> {
    let parent = output_parent(plan, path)?;
    let temp = tempfile::Builder::new()
        .prefix(".ocr-part-")
        .suffix(&format!(".{}", plan.format.extension()))
        .tempfile_in(parent)?;
    export(temp.path(), rows)?;
    temp.as_file().sync_all()?;
    if skip_existing {
        match temp.persist_noclobber(path) {
            Ok(_) => Ok(true),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(e.error.into()),
        }
    } else {
        temp.persist(path).map_err(|e| e.error)?;
        Ok(true)
    }
}
/// The graceful flag is read only between videos, never passed to FFmpeg/OCR.
/// The separate hard flag is reserved for shutdown/crash handling and tests.
pub fn run(
    request: &Request,
    hard_cancel: &AtomicBool,
    stop_after_current: &AtomicBool,
    mut create_backend: impl FnMut() -> Result<Box<dyn OcrBackend>>,
    mut notify: impl FnMut(Event),
) -> Result<Report> {
    if request.tracks.is_empty() {
        bail!("먼저 영상에서 자막 영역을 지정하세요.");
    }
    let plan = &request.plan;
    if fs::canonicalize(&plan.output_root)? != plan.output_root {
        bail!("출력 폴더 위치가 바뀌었습니다. 폴더를 다시 검색하세요.");
    }
    let mut backend: Option<Box<dyn OcrBackend>> = None;
    let mut report = Report {
        plan: plan.clone(),
        outcomes: vec![Outcome::Pending; plan.items.len()],
        stopped: false,
        cancelled: false,
        fatal_error: None,
    };
    for (index, item) in plan.items.iter().enumerate() {
        if hard_cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        if stop_after_current.load(Ordering::Relaxed) {
            report.stopped = true;
            break;
        }
        notify(Event::Started(index));
        let start = Instant::now();
        let mut inference_failed = false;
        let result = (|| -> Result<Outcome> {
            output_parent(plan, &item.output)?;
            if request.skip_existing && item.output.try_exists()? {
                if !fs::metadata(&item.output)?.is_file() {
                    bail!("출력 자막 경로에 파일 대신 폴더가 있습니다.");
                }
                return Ok(Outcome::Skipped);
            }
            check(hard_cancel)?;
            let canonical = fs::canonicalize(&item.input)?;
            if !canonical.starts_with(&plan.input_root) {
                bail!("영상 경로가 입력 폴더 밖으로 바뀌었습니다.");
            }
            notify(Event::Progress {
                index,
                phase: Phase::Probing,
                fraction: None,
            });
            let video = probe(&canonical, &request.settings, hard_cancel)?;
            notify(Event::Progress {
                index,
                phase: Phase::Sampling,
                fraction: None,
            });
            let frames = sample(&video, &request.settings, hard_cancel)?;
            if backend.is_none() {
                notify(Event::Progress {
                    index,
                    phase: Phase::Loading,
                    fraction: None,
                });
                backend = Some(match create_backend() {
                    Ok(value) => value,
                    Err(e) => {
                        report.fatal_error = Some(format!(
                            "모델을 준비하지 못해 대기 영상을 남기고 중단합니다: {e:#}"
                        ));
                        return Err(e);
                    }
                });
            }
            notify(Event::Progress {
                index,
                phase: Phase::Recognizing,
                fraction: Some(0.),
            });
            let mut last = Instant::now();
            let result = pipeline_tracks(
                &video,
                &frames,
                &request.tracks,
                &request.settings,
                backend.as_mut().unwrap().as_mut(),
                hard_cancel,
                |p, _| {
                    if last.elapsed() >= Duration::from_millis(250) || p >= 1. {
                        notify(Event::Progress {
                            index,
                            phase: Phase::Recognizing,
                            fraction: Some(p),
                        });
                        last = Instant::now();
                    }
                },
            );
            if result.is_err() {
                inference_failed = true;
            }
            let rows = result?;
            check(hard_cancel)?;
            notify(Event::Progress {
                index,
                phase: Phase::Saving,
                fraction: Some(1.),
            });
            let saved = save(plan, &item.output, &rows, request.skip_existing)?;
            Ok(if saved {
                Outcome::Saved {
                    segments: rows.len(),
                    seconds: start.elapsed().as_secs_f64(),
                }
            } else {
                Outcome::Skipped
            })
        })();
        let outcome = match result {
            Ok(value) => value,
            Err(e) => Outcome::Failed {
                error: format!("{e:#}"),
            },
        };
        if inference_failed {
            backend = None;
        }
        report.outcomes[index] = outcome.clone();
        notify(Event::Finished { index, outcome });
        if hard_cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        if report.fatal_error.is_some() {
            break;
        }
        if stop_after_current.load(Ordering::Relaxed) {
            report.stopped = index + 1 < plan.items.len();
            break;
        }
    }
    notify(Event::Complete(report.clone()));
    Ok(report)
}
