use crate::{
    ai, ai_translate, check, delete_frames, export, extract_tracks, key, probe, sample,
    skipped_notice, without_failures, OcrBackend, RegionTrack, Settings, SkippedFrame, Video,
};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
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
            Self::Ass => "ASS · 위치·색 포함",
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
    /// Folders and files that were left out because they could not be read.
    #[serde(default)]
    pub unreadable: Vec<PathBuf>,
}
impl Plan {
    /// Sums up a search for the user.
    pub fn notice(&self) -> String {
        const SHOWN: usize = 3;
        let mut text = format!(
            "영상 {}개를 찾았습니다. 공통 영역과 저장 위치를 확인하고 시작하세요.",
            self.items.len()
        );
        if !self.unreadable.is_empty() {
            let name = |p: &PathBuf| {
                p.strip_prefix(&self.input_root)
                    .unwrap_or(p)
                    .display()
                    .to_string()
            };
            let names: Vec<_> = self.unreadable.iter().take(SHOWN).map(name).collect();
            let more = match self.unreadable.len().saturating_sub(SHOWN) {
                0 => String::new(),
                more => format!(" 외 {more}곳"),
            };
            text += &format!(
                " 읽을 수 없는 곳은 건너뛰었습니다: {}{more}",
                names.join(", ")
            );
        }
        text
    }
}
#[derive(Clone)]
pub struct Request {
    pub plan: Plan,
    pub settings: Settings,
    pub tracks: Vec<RegionTrack>,
    pub skip_existing: bool,
    /// Also saves a translation of each file.
    pub translate: Option<Arc<ai::Client>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Probing,
    Sampling,
    Loading,
    Recognizing,
    Saving,
    Translating,
}
impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Probing => "영상 정보 확인",
            Self::Sampling => "프레임 준비",
            Self::Loading => "OCR 모델 준비",
            Self::Recognizing => "자막 인식",
            Self::Saving => "자막 저장",
            Self::Translating => "번역",
        }
    }
}
/// What became of the translation of a saved file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Translation {
    /// Comes after all videos were read, when the graphics card is free.
    Waiting,
    /// `left` subtitles are still Japanese in it.
    Saved {
        left: usize,
    },
    Failed {
        error: String,
    },
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    #[default]
    Pending,
    Saved {
        segments: usize,
        seconds: f64,
        /// Frames left without a subtitle; the file is complete apart from these.
        #[serde(default)]
        skipped: Vec<SkippedFrame>,
        /// Start times of subtitles that may be scenery read as text, if that was checked.
        #[serde(default)]
        doubts: Vec<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        translation: Option<Translation>,
    },
    Skipped,
    Failed {
        error: String,
    },
}
impl Outcome {
    pub fn translation(&self) -> Option<&Translation> {
        match self {
            Self::Saved { translation, .. } => translation.as_ref(),
            _ => None,
        }
    }
    fn set_translation(&mut self, new: Translation) {
        if let Self::Saved { translation, .. } = self {
            *translation = Some(new);
        }
    }
    pub fn label(&self) -> String {
        match self {
            Self::Pending => "대기".into(),
            Self::Saved {
                segments,
                seconds,
                skipped,
                doubts,
                translation,
            } => {
                let mut label = format!("저장 완료 · {segments}개 · {seconds:.1}초");
                if !skipped.is_empty() {
                    label += &format!(" · 못 읽은 장면 {}장", skipped.len());
                }
                if !doubts.is_empty() {
                    label += &format!(" · 배경 의심 {}개", doubts.len());
                }
                match translation {
                    None => {}
                    Some(Translation::Waiting) => label += " · 번역 대기",
                    Some(Translation::Saved { left: 0 }) => label += " · 번역 완료",
                    Some(Translation::Saved { left }) => label += &format!(" · 번역 {left}개 빠짐"),
                    Some(Translation::Failed { .. }) => label += " · 번역 실패",
                }
                label
            }
            Self::Skipped => "기존 자막 건너뜀".into(),
            Self::Failed { .. } => "실패 · 상세 확인".into(),
        }
    }
    /// What went wrong and what to do about it, for a tooltip.
    pub fn detail(&self) -> Option<String> {
        match self {
            Self::Failed { error } => Some(error.clone()),
            Self::Saved {
                skipped,
                doubts,
                translation,
                ..
            } => {
                let mut parts = Vec::new();
                if !skipped.is_empty() {
                    parts.push(format!(
                        "{}\n저장된 자막이 있으므로 ‘이미 있는 자막은 건너뛰기’를 끄고 다시 실행해야 새로 읽습니다.",
                        skipped_notice(skipped)
                    ));
                }
                if !doubts.is_empty() {
                    let shown = doubts.iter().take(10).map(|t| crate::timestamp(*t));
                    let more = doubts.len().saturating_sub(10);
                    parts.push(format!(
                        "배경을 글자로 잘못 읽은 것으로 의심되는 자막 {}개도 그대로 저장했습니다. 확인할 시각: {}{}",
                        doubts.len(),
                        shown.collect::<Vec<_>>().join(" / "),
                        if more > 0 { format!(" 외 {more}개") } else { String::new() }
                    ));
                }
                const AGAIN: &str = "원문 자막은 저장했습니다. ‘이미 있는 자막은 건너뛰기’를 켠 채 다시 시작하면 번역이 없는 영상만 다시 합니다. 읽어 둔 글자를 다시 쓰므로 처음보다 빠릅니다.";
                match translation {
                    Some(Translation::Waiting) => parts.push(format!("아직 번역하지 않았습니다. {AGAIN}")),
                    Some(Translation::Failed { error }) => {
                        parts.push(format!("번역하지 못했습니다. {error}\n{AGAIN}"))
                    }
                    Some(Translation::Saved { left }) if *left > 0 => parts.push(format!(
                        "AI가 번역을 돌려주지 않은 자막 {left}개는 번역 파일에 원문으로 남아 있습니다."
                    )),
                    _ => {}
                }
                (!parts.is_empty()).then(|| parts.join("\n\n"))
            }
            _ => None,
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
    /// Translations that were saved, failed and still wait.
    pub fn translations(&self) -> (usize, usize, usize) {
        let mut count = (0, 0, 0);
        for translation in self.outcomes.iter().filter_map(Outcome::translation) {
            match translation {
                Translation::Saved { .. } => count.0 += 1,
                Translation::Failed { .. } => count.1 += 1,
                Translation::Waiting => count.2 += 1,
            }
        }
        count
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
    // Drives hold folders nobody may read; they must not hide the videos in the others.
    let mut unreadable = Vec::new();
    while let Some(folder) = folders.pop() {
        check(cancel)?;
        let entries = match fs::read_dir(&folder) {
            Err(_) if folder != input_root => {
                unreadable.push(folder);
                continue;
            }
            entries => {
                entries.with_context(|| format!("폴더를 읽을 수 없습니다: {}", folder.display()))?
            }
        };
        for entry in entries {
            check(cancel)?;
            let Ok(entry) = entry else {
                unreadable.push(folder.clone());
                break;
            };
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                unreadable.push(path);
                continue;
            };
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
    unreadable.sort();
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
        unreadable,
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
/// Where the translation of an output goes: `name.ko.ass`, which players open with `name.mp4`.
fn translated_output(plan: &Plan, output: &Path) -> PathBuf {
    let extension = plan.format.extension();
    let path = output.with_extension(format!("ko.{extension}"));
    let taken = |i: &Item| path_key(&i.output) == path_key(&path);
    if plan.items.iter().any(taken) {
        // A video that is itself called `name.ko.mp4`.
        return output.with_extension(format!("translated.ko.{extension}"));
    }
    path
}
/// Translates the subtitles of one video and saves them next to the original.
fn translate_video(
    request: &Request,
    client: &ai::Client,
    index: usize,
    rows: &[crate::Segment],
    down: &mut Option<String>,
    cancel: &AtomicBool,
    notify: &mut impl FnMut(Event),
) -> Translation {
    if let Some(error) = down {
        return Translation::Failed {
            error: error.clone(),
        };
    }
    let mut progress = |fraction| {
        notify(Event::Progress {
            index,
            phase: Phase::Translating,
            fraction: Some(fraction),
        })
    };
    progress(0.);
    let done = ai_translate::translate(client, rows, None, cancel, progress);
    if done.error.is_some() && cancel.load(Ordering::Relaxed) {
        return Translation::Waiting;
    }
    if let Some(e) = done.error {
        let error = format!("{e:#}");
        if done.down {
            *down = Some(error.clone());
        }
        return Translation::Failed { error };
    }
    let plan = &request.plan;
    let path = translated_output(plan, &plan.items[index].output);
    match save(plan, &path, &done.rows, request.skip_existing) {
        Ok(_) => Translation::Saved { left: done.left },
        Err(e) => Translation::Failed {
            error: format!("{e:#}"),
        },
    }
}
/// Whether an earlier run left nothing to do for a video.
fn finished(request: &Request, item: &Item) -> Result<bool> {
    if !request.skip_existing || !item.output.try_exists()? {
        return Ok(false);
    }
    if !fs::metadata(&item.output)?.is_file() {
        bail!("출력 자막 경로에 파일 대신 폴더가 있습니다.");
    }
    Ok(request.translate.is_none()
        || translated_output(&request.plan, &item.output).try_exists()?)
}
fn open(request: &Request, item: &Item, cancel: &AtomicBool) -> Result<Video> {
    let canonical = fs::canonicalize(&item.input)?;
    if !canonical.starts_with(&request.plan.input_root) {
        bail!("영상 경로가 입력 폴더 밖으로 바뀌었습니다.");
    }
    probe(&canonical, &request.settings, cancel)
}
/// The video whose frames are prepared while the one before it is read. Its turn comes later:
/// then the frames are found in the cache, and whatever went wrong happens again and is reported.
struct Early<'scope> {
    index: usize,
    work: thread::ScopedJoinHandle<'scope, Option<Video>>,
}
impl<'scope> Early<'scope> {
    fn start<'env>(
        scope: &'scope thread::Scope<'scope, 'env>,
        request: &'env Request,
        after: usize,
        cancel: &'env AtomicBool,
    ) -> Option<Self> {
        let mut rest = request.plan.items.iter().enumerate().skip(after + 1);
        let (index, item) = rest.find(|(_, i)| !finished(request, i).unwrap_or(true))?;
        let work = scope.spawn(move || {
            let video = open(request, item, cancel).ok()?;
            let _ = sample(&video, &request.settings, cancel);
            Some(video)
        });
        Some(Self { index, work })
    }
    /// Waits for the frames, unless the user has had enough.
    fn wait(self, cancel: &AtomicBool, enough: &AtomicBool) -> Option<Video> {
        while !self.work.is_finished() {
            if cancel.load(Ordering::Relaxed) {
                enough.store(true, Ordering::Relaxed);
            }
            thread::sleep(Duration::from_millis(20));
        }
        self.work.join().ok().flatten()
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
    let translator = request.translate.as_deref();
    // Read but not translated yet, because the AI needs the same graphics card.
    let mut waiting: Vec<(usize, Vec<crate::Segment>)> = Vec::new();
    // Why there is no point in asking the AI any more.
    let mut down = None;
    let mut report = Report {
        plan: plan.clone(),
        outcomes: vec![Outcome::Pending; plan.items.len()],
        stopped: false,
        cancelled: false,
        fatal_error: None,
    };
    let enough = AtomicBool::new(false);
    thread::scope(|scope| {
        let mut early: Option<Early> = None;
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
            let result = (|| -> Result<Outcome> {
                output_parent(plan, &item.output)?;
                if finished(request, item)? {
                    return Ok(Outcome::Skipped);
                }
                check(hard_cancel)?;
                notify(Event::Progress {
                    index,
                    phase: Phase::Probing,
                    fraction: None,
                });
                let video = open(request, item, hard_cancel)?;
                notify(Event::Progress {
                    index,
                    phase: Phase::Sampling,
                    fraction: None,
                });
                if let Some(ready) = early.take_if(|e| e.index == index) {
                    ready.wait(hard_cancel, &enough);
                }
                let frames = sample(&video, &request.settings, hard_cancel)?;
                if early.is_none() {
                    early = Early::start(scope, request, index, &enough);
                }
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
                let result = extract_tracks(
                    &video,
                    &frames,
                    &request.tracks,
                    &request.settings,
                    backend.as_mut().unwrap().as_mut(),
                    hard_cancel,
                    |p, _| {
                        notify(Event::Progress {
                            index,
                            phase: Phase::Recognizing,
                            fraction: Some(p),
                        });
                    },
                );
                let extraction = result?;
                check(hard_cancel)?;
                notify(Event::Progress {
                    index,
                    phase: Phase::Saving,
                    fraction: Some(1.),
                });
                let saved = save(
                    plan,
                    &item.output,
                    &extraction.segments,
                    request.skip_existing,
                )?;
                if request.settings.drop_frames {
                    // Only disk space is at stake, so the saved subtitles still count as done.
                    let _ = delete_frames(&video);
                }
                let translation = match translator {
                    None => None,
                    Some(client) if client.is_local() => {
                        waiting.push((index, extraction.segments.clone()));
                        Some(Translation::Waiting)
                    }
                    Some(client) => Some(translate_video(
                        request,
                        client,
                        index,
                        &extraction.segments,
                        &mut down,
                        hard_cancel,
                        &mut notify,
                    )),
                };
                // The file may be from before, and only its translation new.
                Ok(if saved || translation.is_some() {
                    Outcome::Saved {
                        segments: extraction
                            .segments
                            .iter()
                            .filter(|r| !without_failures(&r.text).is_empty())
                            .count(),
                        seconds: start.elapsed().as_secs_f64(),
                        skipped: extraction.skipped,
                        doubts: extraction
                            .segments
                            .iter()
                            .filter(|r| r.doubt.is_some())
                            .map(|r| r.start)
                            .collect(),
                        translation,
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
            if backend.as_ref().is_some_and(|b| !b.usable()) {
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
        // Nobody will read these frames now, and they take gigabytes.
        enough.store(true, Ordering::Relaxed);
        let unread = early.and_then(|e| e.wait(hard_cancel, &enough));
        if let Some(video) = unread.filter(|_| request.settings.drop_frames) {
            let _ = delete_frames(&video);
        }
    });
    if let Some(client) = translator.filter(|_| !waiting.is_empty()) {
        // The OCR model makes room for the one that translates.
        drop(backend.take());
        for (index, rows) in waiting {
            if hard_cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                break;
            }
            if stop_after_current.load(Ordering::Relaxed) {
                report.stopped = true;
                break;
            }
            let translation = translate_video(
                request,
                client,
                index,
                &rows,
                &mut down,
                hard_cancel,
                &mut notify,
            );
            let outcome = &mut report.outcomes[index];
            outcome.set_translation(translation);
            notify(Event::Finished {
                index,
                outcome: outcome.clone(),
            });
        }
        report.cancelled |= hard_cancel.load(Ordering::Relaxed);
        client.release();
    }
    notify(Event::Complete(report.clone()));
    Ok(report)
}
