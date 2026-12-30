//! Reads the subtitles of a video: frame by frame, then as rows with a beginning and an end.
use crate::{
    cache::{key, read_cache, write_atomic},
    check, color, has_failed,
    skim::{self, Look, Skim},
    skipped_notice, sort_segments, temporal,
    timing::{self, Fitted},
    video::strips,
    video_cache, without_failures, Feed, Frame, OcrBackend, Recognition, Region, RegionTrack,
    Segment, Settings, SkippedFrame, SubtitleLane, Video,
};
use anyhow::{anyhow, bail, Result};
use std::{
    collections::HashMap,
    fs,
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

/// Nothing in the whole video could be read; every other error stops a batch.
#[derive(Debug)]
pub struct Unreadable(pub String);
impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OCR: {}", self.0)
    }
}
impl std::error::Error for Unreadable {}
pub fn preprocess(img: image::DynamicImage, s: &Settings) -> image::DynamicImage {
    let mut img = img;
    if s.upscale {
        img = img.resize_exact(
            img.width().saturating_mul(2).min(8192),
            img.height().saturating_mul(2).min(8192),
            image::imageops::FilterType::Lanczos3,
        );
    }
    if s.gray {
        img = img.grayscale();
    }
    if s.contrast != 0. {
        img = img.adjust_contrast(s.contrast);
    }
    if s.sharpen {
        img = img.unsharpen(1., 1);
    }
    img
}
pub fn aggregate(
    segments: &mut Vec<Segment>,
    r: Recognition,
    time: f64,
    end: f64,
    frame: PathBuf,
    crop: PathBuf,
) {
    if r.text.trim().is_empty() {
        return;
    }
    if let Some(last) = segments.last_mut() {
        if last.text == r.text
            && last.model == r.model
            && last.revision == r.revision
            && (last.end - time).abs() < 0.002
        {
            last.end = end;
            last.observations += 1;
            return;
        }
    }
    let review = r.confidence.is_none() || r.text.is_ascii();
    segments.push(Segment {
        lane: SubtitleLane::Single,
        start: time,
        end,
        text: r.text,
        model: r.model,
        revision: r.revision,
        review,
        frame,
        crop,
        elapsed_ms: r.elapsed_ms,
        confidence: r.confidence,
        observations: 1,
        variants: Vec::new(),
        merge_kind: None,
        edited: false,
        colors: None,
        accents: Vec::new(),
        doubt: None,
        original: None,
    });
}
pub struct Extraction {
    pub segments: Vec<Segment>,
    pub skipped: Vec<SkippedFrame>,
    /// Whether the check for scenery read as text could tell. None if it was not asked for.
    pub judged: Option<bool>,
    /// How many times were corrected. None if that is off or the frames came without what it
    /// takes, see `sample_for`.
    pub fitted: Option<Fitted>,
}
/// An empty subtitle file would look like a success although nothing could be read.
fn ensure_readable(result: Extraction) -> Result<Extraction> {
    let mut texts = result.segments.iter().map(|r| without_failures(&r.text));
    if !result.skipped.is_empty() && texts.all(|t| t.is_empty()) {
        let notice = skipped_notice(&result.skipped);
        return Err(Unreadable(format!("읽어 낸 자막이 없습니다. {notice}")).into());
    }
    Ok(result)
}
/// Rows only. Use `extract_tracks` to also learn which frames were skipped.
pub fn pipeline(
    v: &Video,
    frames: &[Frame],
    region: Region,
    s: &Settings,
    ocr: &mut dyn OcrBackend,
    c: &AtomicBool,
    progress: impl FnMut(f32, &[Segment]),
) -> Result<Vec<Segment>> {
    let (result, _) = extract_region(v, &Feed::of(frames), region, s, ocr, c, progress)?;
    ensure_readable(result).map(|e| e.segments)
}
/// Threads for work on pictures.
pub(crate) fn threads() -> usize {
    thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 8))
}
/// The area of a picture the way the model gets to see it: the hash of its PNG, and the PNG.
type Input = (String, Vec<u8>);
/// The input for the model, and how the area looks if that is needed.
type Prepared = (Input, Option<Look>);
fn prepare(frame: &Frame, region: Region, s: &Settings) -> Result<Prepared> {
    let area = region.crop(&image::open(&frame.path)?)?;
    let look = s.skip_same.then(|| Look::new(&area));
    let img = preprocess(area, s);
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png)?;
    let png = png.into_inner();
    Ok(((key(&png), png), look))
}
/// Prepares pictures on other threads before the model asks for them.
struct Ahead {
    jobs: mpsc::Sender<(usize, Frame)>,
    made: mpsc::Receiver<(usize, Result<Prepared>)>,
    ready: HashMap<usize, Result<Input>>,
    looks: HashMap<usize, Look>,
    sent: usize,
}
impl Ahead {
    fn start<'scope>(
        scope: &'scope thread::Scope<'scope, '_>,
        make: &'scope (impl Fn(&Frame) -> Result<Prepared> + Sync),
    ) -> Self {
        let (jobs, waiting) = mpsc::channel::<(usize, Frame)>();
        let (tx, made) = mpsc::channel();
        let waiting = Arc::new(Mutex::new(waiting));
        for _ in 0..threads() {
            let (waiting, tx) = (waiting.clone(), tx.clone());
            scope.spawn(move || loop {
                let job = waiting.lock().unwrap().recv();
                let Ok((index, frame)) = job else { break };
                let picture = catch_unwind(AssertUnwindSafe(|| make(&frame)));
                let stopped = |_| Err(anyhow!("장면을 준비하던 작업이 멈췄습니다."));
                // After an error or a cancellation nobody waits for more.
                if tx.send((index, picture.unwrap_or_else(stopped))).is_err() {
                    break;
                }
            });
        }
        Self {
            jobs,
            made,
            ready: HashMap::new(),
            looks: HashMap::new(),
            sent: 0,
        }
    }
    /// Starts with the pictures before `limit` that are there.
    fn prepare(&mut self, frames: &[Frame], limit: usize) {
        while self.sent < limit.min(frames.len()) {
            let _ = self.jobs.send((self.sent, frames[self.sent].clone()));
            self.sent += 1;
        }
    }
    fn wait(&mut self, index: usize, c: &AtomicBool) -> Result<()> {
        while !self.ready.contains_key(&index) {
            check(c)?;
            if let Ok((index, picture)) = self.made.recv_timeout(Duration::from_millis(50)) {
                let input = picture.map(|(input, look)| {
                    self.looks.extend(look.map(|look| (index, look)));
                    input
                });
                self.ready.insert(index, input);
            }
        }
        Ok(())
    }
    fn take(&mut self, index: usize, c: &AtomicBool) -> Result<Input> {
        self.wait(index, c)?;
        self.ready.remove(&index).expect("just waited for")
    }
    /// Whether the letters of two pictures that were read are in those between them as well.
    fn stays(&mut self, first: usize, last: usize, c: &AtomicBool) -> bool {
        // None if one could not be prepared. That is for whoever wants to read it.
        let mut look = || {
            for index in first + 1..last {
                if !self.looks.contains_key(&index) {
                    self.wait(index, c).ok()?;
                }
            }
            let between: Option<Vec<_>> = (first + 1..last).map(|i| self.looks.get(&i)).collect();
            let (first, last) = (self.looks.get(&first)?, self.looks.get(&last)?);
            Some(Look::stays(first, last, between?.into_iter()))
        };
        look().unwrap_or(false)
    }
    /// Drops what nobody will ask for any more: pictures that are settled, and the looks of
    /// those that are too far back.
    fn forget(&mut self, settled: impl Fn(usize) -> bool, done: usize) {
        self.ready.retain(|&i, _| !settled(i));
        self.looks.retain(|&i, _| i + skim::STEP >= done);
    }
}
/// A picture the model is asked to read.
struct Asked {
    hash: String,
    crop: PathBuf,
    cache: PathBuf,
    /// The frames that look like this.
    frames: Vec<usize>,
}
/// Also returns the picture of the area for every frame that was not skipped.
fn extract_region(
    v: &Video,
    feed: &Feed,
    region: Region,
    s: &Settings,
    ocr: &mut dyn OcrBackend,
    c: &AtomicBool,
    mut progress: impl FnMut(f32, &[Segment]),
) -> Result<(Extraction, Vec<Option<PathBuf>>)> {
    let root = video_cache(v)?;
    let cropdir = root.join("crops");
    let resultdir = root.join("ocr");
    fs::create_dir_all(&cropdir)?;
    fs::create_dir_all(&resultdir)?;
    let mut segments = Vec::new();
    let mut skipped = Vec::new();
    let mut crops: Vec<Option<PathBuf>> = Vec::new();
    let identity = ocr.identity();
    let (settings, old_settings) = (s.ocr_cache_settings(), s.old_ocr_cache_settings());
    // A failure is tried again: the text detector may have been installed since.
    let read = |path: &Path| read_cache(path).filter(|r: &Recognition| !has_failed(&r.text));
    let together = ocr.together().max(1);
    // Enough for the model to be asked for `together` pictures even if most are skipped.
    let ahead = 4 * together + skim::STEP + 2;
    let make = |frame: &Frame| prepare(frame, region, s);
    thread::scope(|scope| {
        let mut pictures = Ahead::start(scope, &make);
        let mut frames = Vec::new();
        let mut skim = Skim::new(s.skip_same);
        // Pictures of this run that need no second look.
        let mut seen: HashMap<String, Recognition> = HashMap::new();
        // The frames before this one are part of the segments.
        let mut done = 0;
        let mut share = 0f32;
        let mut idle = false;
        loop {
            let ended = feed.take(&mut frames, idle, c)?;
            let limit = done + ahead;
            pictures.prepare(&frames, limit);
            crops.resize(frames.len(), None);
            let mut asked: Vec<Asked> = Vec::new();
            while asked.len() < together {
                let Some(index) = skim.next(&frames, ended, limit) else {
                    break;
                };
                let (hash, png) = pictures.take(index, c)?;
                let crop = cropdir.join(format!("{hash}.png"));
                // Not on the other threads: two may have the same picture at the same time.
                if fs::read(&crop).map_or(true, |old| old != png) {
                    write_atomic(&crop, &png)?;
                }
                crops[index] = Some(crop.clone());
                if let Some(same) = asked.iter_mut().find(|a| a.hash == hash) {
                    same.frames.push(index);
                    continue;
                }
                let cached = |settings: &str| {
                    let id = key(format!("{identity}:{hash}:{settings}").as_bytes());
                    resultdir.join(format!("{id}.json"))
                };
                let cache = cached(&settings);
                let known = seen.get(&hash).cloned().or_else(|| read(&cache));
                let known = known.or_else(|| {
                    let r = read(&cached(&old_settings))?;
                    // Only saves the look at the old name next time.
                    let _ = serde_json::to_vec(&r).map(|r| write_atomic(&cache, &r));
                    Some(r)
                });
                match known {
                    Some(r) => {
                        if s.fast {
                            seen.insert(hash, r.clone());
                        }
                        skim.tell(index, r, |a, b| pictures.stays(a, b, c));
                    }
                    None => asked.push(Asked {
                        hash,
                        crop,
                        cache,
                        frames: vec![index],
                    }),
                }
            }
            idle = asked.is_empty();
            if !idle {
                let images: Vec<_> = asked.iter().map(|a| a.crop.clone()).collect();
                let answers = ocr.recognize_all(&images, c)?;
                check(c)?;
                for (asked, r) in asked.into_iter().zip(answers) {
                    let failed = has_failed(&r.text);
                    if !failed {
                        write_atomic(&asked.cache, &serde_json::to_vec(&r)?)?;
                    }
                    if failed || s.fast {
                        seen.insert(asked.hash, r.clone());
                    }
                    for index in asked.frames {
                        skim.tell(index, r.clone(), |a, b| pictures.stays(a, b, c));
                    }
                }
            }
            while let Some(r) = skim.get(done) {
                let frame = &frames[done];
                // Some files claim to be shorter than the time of their last picture.
                let end = match frames.get(done + 1) {
                    Some(next) => next.time,
                    None if !ended => break,
                    None if v.duration > frame.time => v.duration,
                    None => frame.time + 1. / s.fps as f64,
                };
                if has_failed(&r.text) {
                    skipped.push(SkippedFrame {
                        lane: SubtitleLane::Single,
                        time: frame.time,
                    });
                }
                // The first frame of a segment is never a skipped one, which says what the
                // frame before it does.
                let crop = crops[done].clone().unwrap_or_default();
                let r = Recognition::clone(r);
                aggregate(&mut segments, r, frame.time, end, frame.path.clone(), crop);
                done += 1;
                idle = false;
                if ended && done == frames.len() {
                    break;
                }
                // How many there will be is only an estimate at first.
                let all = match ended {
                    true => frames.len(),
                    false => (v.duration * s.fps as f64).max(frames.len() as f64 + 1.) as usize,
                };
                share = share.max(done as f32 / all as f32);
                progress(share, &segments);
            }
            if ended && done == frames.len() {
                return Ok(());
            }
            if ended && idle {
                bail!("읽을 장면을 정하지 못했습니다.");
            }
            pictures.forget(|i| skim.get(i).is_some(), done);
        }
    })?;
    if s.merge_similar {
        segments = temporal::merge_repeated_segments(&segments, c)?.segments;
    }
    check(c)?;
    progress(1., &segments);
    let id = key(format!(
        "temporal-v1:{:?}:{}:{}",
        region,
        serde_json::to_string(s)?,
        identity
    )
    .as_bytes());
    fs::create_dir_all(root.join("segments"))?;
    fs::write(
        root.join("segments").join(format!("{id}.json")),
        serde_json::to_vec_pretty(&segments)?,
    )?;
    let result = Extraction {
        segments,
        skipped,
        judged: None,
        fitted: None,
    };
    Ok((result, crops))
}
/// The frames that show a subtitle best, spread over the time it is there.
fn best_frames(row: &Segment, frames: &[Frame]) -> Vec<usize> {
    const ENOUGH: usize = 5;
    let start = frames.partition_point(|f| f.time < row.start);
    let end = frames.partition_point(|f| f.time < row.end).max(start);
    // It may still be fading at both ends.
    let shown = match end - start > ENOUGH + 1 {
        true => start + 1..end - 1,
        false => start..end,
    };
    let count = shown.len().min(ENOUGH);
    (0..count)
        .map(|i| shown.start + (2 * i + 1) * shown.len() / (2 * count))
        .collect()
}
/// Rows only. Use `extract_tracks` to also learn which frames were skipped.
pub fn pipeline_tracks(
    v: &Video,
    frames: &[Frame],
    tracks: &[RegionTrack],
    s: &Settings,
    ocr: &mut dyn OcrBackend,
    c: &AtomicBool,
    progress: impl FnMut(f32, &[Segment]),
) -> Result<Vec<Segment>> {
    Ok(extract_tracks(v, frames, tracks, s, ocr, c, progress)?.segments)
}
/// Time between two reports of a running extraction.
const REPORT_EVERY: Duration = Duration::from_millis(300);
/// Like `extract_feed` with pictures that are all there.
pub fn extract_tracks(
    v: &Video,
    frames: &[Frame],
    tracks: &[RegionTrack],
    s: &Settings,
    ocr: &mut dyn OcrBackend,
    c: &AtomicBool,
    progress: impl FnMut(f32, &[Segment]),
) -> Result<Extraction> {
    extract_feed(v, &Feed::of(frames), tracks, s, ocr, c, progress)
}
/// Decode once; each ROI is recognized serially using the same resident model. `progress` gets
/// the share that is done and the rows so far every `REPORT_EVERY`, and at the end of each area.
pub fn extract_feed(
    v: &Video,
    feed: &Feed,
    tracks: &[RegionTrack],
    s: &Settings,
    ocr: &mut dyn OcrBackend,
    c: &AtomicBool,
    mut progress: impl FnMut(f32, &[Segment]),
) -> Result<Extraction> {
    if tracks.is_empty()
        || tracks.len() > 2
        || (tracks.len() == 2
            && (tracks[0].lane == tracks[1].lane
                || tracks.iter().any(|t| t.lane == SubtitleLane::Single)))
    {
        bail!("영역은 전체 하나 또는 왼쪽·오른쪽 한 쌍이어야 합니다.");
    }
    let mut complete = Vec::new();
    let mut skipped = Vec::new();
    let mut crops = Vec::new();
    let mut fitted: Option<Fitted> = None;
    let strips = match s.fit_times {
        true => strips(v, tracks, s)?,
        false => Vec::new(),
    };
    // Reading colours comes last and takes a small part of the time.
    let ocr_share = if s.colors || s.doubts { 0.95 } else { 1. };
    let mut reported = Instant::now();
    for (index, track) in tracks.iter().enumerate() {
        check(c)?;
        let (mut part, seen) = extract_region(v, feed, track.region, s, ocr, c, |p, current| {
            // Copying all rows for every picture would take ever longer.
            if p < 1. && reported.elapsed() < REPORT_EVERY {
                return;
            }
            reported = Instant::now();
            let mut combined = complete.clone();
            combined.extend(current.iter().cloned().map(|mut r| {
                r.lane = track.lane;
                r
            }));
            sort_segments(&mut combined);
            let done = (index as f32 + p) / tracks.len() as f32;
            progress(done * ocr_share, &combined);
        })?;
        crops.push(seen);
        if let Some(strip) = strips.get(index) {
            if let Some(done) = timing::fit(&mut part.segments, &feed.all(c)?, strip, v, c)? {
                let all = fitted.get_or_insert_default();
                all.found += done.found;
                all.of += done.of;
            }
        }
        complete.extend(part.segments.into_iter().map(|mut r| {
            r.lane = track.lane;
            r
        }));
        skipped.extend(part.skipped.into_iter().map(|mut f| {
            f.lane = track.lane;
            f
        }));
    }
    sort_segments(&mut complete);
    check(c)?;
    let mut judged = None;
    if s.colors || s.doubts {
        let frames = &feed.all(c)?;
        // What the model saw is a fraction of the whole picture, but only good if unchanged.
        let picture = |track: usize, frame: usize| match &crops[track][frame] {
            Some(crop) if !s.changes_pictures() => image::open(crop).ok(),
            _ => {
                let whole = image::open(&frames[frame].path).ok()?;
                tracks[track].region.crop(&whole).ok()
            }
        };
        let images = |row: &Segment| {
            let Some(track) = tracks.iter().position(|t| t.lane == row.lane) else {
                return Vec::new();
            };
            let best = best_frames(row, frames).into_iter();
            best.filter_map(|frame| Some(picture(track, frame)?.to_rgb8()))
                .collect()
        };
        let told = color::examine(&mut complete, images, s.colors, s.doubts, c)?;
        judged = s.doubts.then_some(told);
        progress(1., &complete);
    }
    let result = ensure_readable(Extraction {
        segments: complete,
        skipped,
        judged,
        fitted,
    })?;
    let id = key(format!(
        "tracks-v1:{}:{}:{}",
        serde_json::to_string(tracks)?,
        serde_json::to_string(s)?,
        ocr.identity()
    )
    .as_bytes());
    fs::write(
        video_cache(v)?.join("segments").join(format!("{id}.json")),
        serde_json::to_vec_pretty(&result.segments)?,
    )?;
    Ok(result)
}
