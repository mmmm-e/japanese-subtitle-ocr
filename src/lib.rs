use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};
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
/// Comes with the packaged app and fetches Python, its packages and FFmpeg.
const INSTALLER: &str = "처음 한 번 설치.bat";
pub(crate) fn install_hint(program: &str, packaged: bool) -> String {
    let remedy = if packaged {
        format!("앱을 끄고 앱 폴더의 ‘{INSTALLER}’을 실행한 뒤 다시 여세요.")
    } else {
        "설치했는지, 설정의 실행 파일 경로가 맞는지 확인하세요.".into()
    };
    format!("{program} 실행 파일을 찾지 못했습니다. {remedy}")
}
pub(crate) fn packaged() -> bool {
    Path::new(INSTALLER).exists()
}
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}
fn terminate_process(child: &mut Child) {
    // Windows venv python.exe may launch another interpreter. Kill the owned tree
    // so cancellation also releases the actual CUDA process, not only its launcher.
    if child.try_wait().ok().flatten().is_none() {
        #[cfg(windows)]
        {
            let _ = command("taskkill")
                .args(["/PID", &child.id().to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = child.kill();
    }
    let _ = child.wait();
}
pub fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled")
    }
    Ok(())
}
pub fn capture(cmd: Command, cancel: &AtomicBool, timeout: Duration) -> Result<Vec<u8>> {
    Ok(capture_all(cmd, cancel, timeout)?.0)
}
/// Standard output and standard error of a finished tool.
fn capture_all(
    mut cmd: Command,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| install_hint("FFmpeg", packaged()))?;
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let a = thread::spawn(move || {
        let mut b = Vec::new();
        BufReader::new(out).read_to_end(&mut b).map(|_| b)
    });
    let b = thread::spawn(move || {
        let mut b = Vec::new();
        BufReader::new(err).read_to_end(&mut b).map(|_| b)
    });
    let start = Instant::now();
    let status = loop {
        if cancel.load(Ordering::Relaxed) || start.elapsed() > timeout {
            terminate_process(&mut child);
            let _ = a.join();
            let _ = b.join();
            bail!("Cancelled or external tool timeout");
        }
        if let Some(s) = child.try_wait()? {
            break s;
        }
        thread::sleep(Duration::from_millis(30));
    };
    let out = a.join().map_err(|_| anyhow!("stdout reader failed"))??;
    let err = b.join().map_err(|_| anyhow!("stderr reader failed"))??;
    if !status.success() {
        bail!("External tool failed: {}", String::from_utf8_lossy(&err));
    }
    Ok((out, err))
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
    fn changes_pictures(&self) -> bool {
        self.upscale || self.gray || self.contrast != 0. || self.sharpen
    }
    /// The key used before, still read so that results from earlier runs are not lost.
    fn old_ocr_cache_settings(&self) -> String {
        let mut s = self.clone();
        s.merge_similar = true;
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
            colors: true,
            doubts: false,
            drop_frames: true,
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Region {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl Default for Region {
    fn default() -> Self {
        Self {
            x: 0.05,
            y: 0.72,
            w: 0.9,
            h: 0.24,
        }
    }
}
impl Region {
    /// Smallest side, as a share of the picture.
    const MIN_SIDE: f32 = 0.005;
    /// Moved by a drag, kept inside the picture.
    pub fn moved(self, dx: f32, dy: f32) -> Self {
        // Not `clamp`: at an edge, rounding can turn the range inside out, which makes it panic.
        let slide = |at: f32, size: f32| at.min(1. - size).max(0.);
        Self {
            x: slide(self.x + dx, self.w),
            y: slide(self.y + dy, self.h),
            ..self
        }
    }
    /// Lower right corner dragged, kept inside the picture.
    pub fn resized(self, dx: f32, dy: f32) -> Self {
        let grow = |size: f32, at: f32| size.min(1. - at).max(Self::MIN_SIDE);
        Self {
            w: grow(self.w + dx, self.x),
            h: grow(self.h + dy, self.y),
            ..self
        }
    }
    /// Drawn from one corner to the other.
    pub fn between(a: (f32, f32), b: (f32, f32)) -> Self {
        let start = |a: f32, b: f32| a.min(b).clamp(0., 1. - Self::MIN_SIDE);
        Self {
            x: start(a.0, b.0),
            y: start(a.1, b.1),
            w: (b.0 - a.0).abs().max(Self::MIN_SIDE),
            h: (b.1 - a.1).abs().max(Self::MIN_SIDE),
        }
    }
    pub fn crop(&self, img: &image::DynamicImage) -> Result<image::DynamicImage> {
        if ![self.x, self.y, self.w, self.h]
            .iter()
            .all(|v| v.is_finite())
            || self.w <= 0.
            || self.h <= 0.
        {
            bail!("Invalid subtitle region");
        }
        let (w, h) = (img.width(), img.height());
        let x = (self.x.clamp(0., 0.999) * w as f32) as u32;
        let y = (self.y.clamp(0., 0.999) * h as f32) as u32;
        Ok(img.crop_imm(
            x,
            y,
            ((self.w * w as f32) as u32).clamp(1, w - x),
            ((self.h * h as f32) as u32).clamp(1, h - y),
        ))
    }
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Video {
    pub path: PathBuf,
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    /// When the first picture appears. The sound may start earlier, and players count from
    /// whichever comes first.
    #[serde(default)]
    pub delay: f64,
}
/// Reads the time from a line of FFmpeg's `showinfo` filter.
fn shown_time(line: &str) -> Option<f64> {
    let rest = line.split("pts_time:").nth(1)?;
    rest.split_whitespace().next()?.parse().ok()
}
/// Time of the first decodable picture on the file's own clock. Without `-copyts` FFmpeg may
/// restart the clock at the picture (it does for TS), which would hide the delay.
fn first_picture(path: &Path, s: &Settings, c: &AtomicBool) -> Result<Option<f64>> {
    let mut cmd = command(&s.ffmpeg);
    cmd.args(["-hide_banner", "-copyts", "-i"]).arg(path).args([
        "-map",
        "0:v:0",
        "-frames:v",
        "1",
        "-vf",
        "showinfo",
        "-f",
        "null",
        "-",
    ]);
    let (_, log) = capture_all(cmd, c, Duration::from_secs(60))?;
    Ok(String::from_utf8_lossy(&log).lines().find_map(shown_time))
}
pub fn probe(path: &Path, s: &Settings, c: &AtomicBool) -> Result<Video> {
    let mut cmd = command(&s.ffprobe);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height,duration:stream_side_data=rotation:format=duration,start_time",
        "-of",
        "json",
    ])
    .arg(path);
    let v: serde_json::Value = serde_json::from_slice(&capture(cmd, c, Duration::from_secs(30))?)?;
    let st = &v["streams"][0];
    let duration = v["format"]["duration"]
        .as_str()
        .or(st["duration"].as_str())
        .context("Video duration unavailable")?
        .parse::<f64>()?;
    if !duration.is_finite() || duration <= 0. {
        bail!("Invalid video duration");
    }
    let mut width = st["width"].as_u64().context("No video width")? as u32;
    let mut height = st["height"].as_u64().context("No video height")? as u32;
    // FFmpeg turns decoded frames upright, so report the upright size as well.
    let rotation = st["side_data_list"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|d| d["rotation"].as_f64())
        .unwrap_or(0.);
    if (rotation.rem_euclid(180.) - 90.).abs() < 1. {
        std::mem::swap(&mut width, &mut height);
    }
    let origin = v["format"]["start_time"]
        .as_str()
        .and_then(|t| t.parse::<f64>().ok());
    let delay = match (first_picture(path, s, c)?, origin) {
        (Some(first), Some(origin)) => (first - origin).max(0.),
        _ => 0.,
    };
    Ok(Video {
        path: path.to_path_buf(),
        duration,
        width,
        height,
        delay,
    })
}
/// The picture that is on screen at a time. After the last one, as at the very end or while
/// only the sound goes on, that is still the last one.
pub fn preview(v: &Video, t: f64, s: &Settings, c: &AtomicBool) -> Result<image::DynamicImage> {
    let picture = |seek: f64, filter: &[String]| {
        let mut cmd = command(&s.ffmpeg);
        cmd.args(["-v", "error", "-ss", &seek.to_string(), "-i"])
            .arg(&v.path)
            .args(["-map", "0:v:0"])
            .args(filter)
            .args(["-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "-"]);
        capture(cmd, c, Duration::from_secs(60))
    };
    let mut bytes = picture(t, &[])?;
    // Start early enough to meet the last picture and hold it up to the wanted time.
    for back in [1., 10., 100., t] {
        if !bytes.is_empty() {
            break;
        }
        let seek = (t - back).max(0.);
        let hold = format!("tpad=stop=-1:stop_mode=clone,select='gte(t,{})'", t - seek);
        bytes = picture(seek, &["-vf".into(), hold])?;
    }
    Ok(image::load_from_memory(&bytes)?)
}
pub fn key(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
/// Publish a complete file or nothing, so an interrupted write leaves no partial cache. Only a
/// power cut could, and whatever is read from the cache is checked: waiting for the disk each
/// time would take longer than reading the subtitle.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("Cache path has no parent")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}
/// The key of a JSON value whatever the order of its fields. Whether serde_json sorts them itself
/// depends on what other crates ask of it, and stored results are found by this key.
fn sorted_key(value: &serde_json::Value) -> String {
    let mut value = value.clone();
    value.sort_all_objects();
    key(value.to_string().as_bytes())
}
/// A missing or damaged cache entry is None and gets rebuilt.
fn read_cache<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}
pub fn video_cache(v: &Video) -> Result<PathBuf> {
    let meta = fs::metadata(&v.path)?;
    let id = key(format!(
        "{}:{}:{:?}",
        fs::canonicalize(&v.path)?.display(),
        meta.len(),
        meta.modified()?
    )
    .as_bytes());
    let p = PathBuf::from(".cache").join(id);
    fs::create_dir_all(&p)?;
    fs::write(p.join("metadata.json"), serde_json::to_vec_pretty(v)?)?;
    Ok(p)
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Frame {
    pub time: f64,
    pub path: PathBuf,
}
/// Deletes the full-size pictures of a video, which nothing opens once it is extracted: those
/// of every frame rate, also from cancelled runs. What was read and the pictures cut out for
/// the subtitles stay. Returns how many bytes this gave back.
pub fn delete_frames(v: &Video) -> Result<u64> {
    let mut freed = 0;
    for entry in fs::read_dir(video_cache(v)?)? {
        let entry = entry?;
        // A link is no folder here, so nothing outside the cache can be meant.
        let ours = entry.file_name().to_string_lossy().starts_with("frames-");
        if !ours || !entry.file_type()?.is_dir() {
            continue;
        }
        let dir = entry.path();
        // Goes first: it must not vouch for pictures if this is interrupted.
        let manifest = dir.join("manifest.json");
        if manifest.exists() {
            fs::remove_file(manifest)?;
        }
        for picture in fs::read_dir(&dir)? {
            freed += picture?.metadata()?.len();
        }
        fs::remove_dir_all(dir)?;
    }
    Ok(freed)
}
/// Picks frames for OCR, timed on the same clock as playback.
pub fn sample(v: &Video, s: &Settings, c: &AtomicBool) -> Result<Vec<Frame>> {
    let mut frames = sample_from_first(v, s, c)?;
    for frame in &mut frames {
        frame.time += v.delay;
    }
    Ok(frames)
}
/// Times count from the first picture; the cached manifest stores them this way.
fn sample_from_first(v: &Video, s: &Settings, c: &AtomicBool) -> Result<Vec<Frame>> {
    let dir = video_cache(v)?.join(format!("frames-{}-pts-v1", s.fps));
    fs::create_dir_all(&dir)?;
    let manifest = dir.join("manifest.json");
    if let Some(f) = read_cache::<Vec<Frame>>(&manifest) {
        if f.iter().all(|f| f.path.exists()) {
            return Ok(f);
        }
    }
    // FFmpeg rewrites frames in place; a stale manifest must not vouch for them.
    if manifest.exists() {
        fs::remove_file(&manifest)?;
    }
    let mut cmd = command(&s.ffmpeg);
    cmd.args(["-hide_banner","-y","-i"]).arg(&v.path).args(["-map","0:v:0","-an","-vf",&format!("setpts=PTS-STARTPTS,select='isnan(prev_selected_t)+gte(t-prev_selected_t,{})',showinfo",1./s.fps as f64),"-fps_mode","vfr"])
        // The same pixels for a little more disk space, written several times faster.
        .args(["-compression_level","1","-pred","up"]).arg(dir.join("%08d.png"));
    // showinfo stderr is captured separately to preserve source PTS rather than frame-index timing.
    let mut child = cmd.stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut times = Vec::new();
        let mut tail = String::new();
        // FFmpeg echoes container tags verbatim, and Japanese files may hold Shift-JIS there.
        for l in BufReader::new(stderr)
            .split(b'\n')
            .map_while(std::result::Result::ok)
        {
            let l = String::from_utf8_lossy(&l).into_owned();
            times.extend(shown_time(&l));
            tail = l;
        }
        let _ = tx.send((times, tail));
    });
    let start = Instant::now();
    let status = loop {
        if c.load(Ordering::Relaxed) || start.elapsed() > Duration::from_secs(86400) {
            terminate_process(&mut child);
            let _ = reader.join();
            bail!("Cancelled or decode timeout");
        }
        if let Some(s) = child.try_wait()? {
            break s;
        }
        thread::sleep(Duration::from_millis(50));
    };
    let _ = reader.join();
    let (times, tail) = rx.recv()?;
    if !status.success() {
        bail!("FFmpeg: {tail}");
    }
    let frames: Vec<_> = times
        .into_iter()
        .enumerate()
        .map(|(i, time)| Frame {
            time,
            path: dir.join(format!("{:08}.png", i + 1)),
        })
        .collect();
    if frames.is_empty() || frames.iter().any(|f| !f.path.exists()) {
        bail!("Frame/PTS manifest mismatch");
    }
    write_atomic(&manifest, &serde_json::to_vec(&frames)?)?;
    Ok(frames)
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Recognition {
    pub text: String,
    pub elapsed_ms: f64,
    pub confidence: Option<f32>,
    pub model: String,
    pub revision: String,
    pub device: String,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Capabilities {
    pub input: String,
    pub gpu: bool,
    pub confidence: bool,
    pub max_concurrency: u32,
    pub internal_grayscale: bool,
    pub multiline_reliable: bool,
}
/// Stands for text the model could not finish reading, alone or as a line among others
/// (worker/detector.py). It is there to be corrected and never gets into a subtitle file.
pub const FAILED_TEXT: &str = "[인식 실패]";
fn failed_line(line: &str) -> bool {
    line.trim() == FAILED_TEXT
}
pub fn has_failed(text: &str) -> bool {
    text.lines().any(failed_line)
}
pub fn without_failures(text: &str) -> String {
    let lines: Vec<_> = text.lines().filter(|l| !failed_line(l)).collect();
    lines.join("\n").trim().into()
}
/// Nothing in the whole video could be read; every other error stops a batch.
#[derive(Debug)]
pub struct Unreadable(pub String);
impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OCR: {}", self.0)
    }
}
impl std::error::Error for Unreadable {}
pub trait OcrBackend {
    fn capabilities(&self) -> Capabilities;
    fn identity(&self) -> String;
    fn recognize(&mut self, image: &Path, c: &AtomicBool) -> Result<Recognition>;
    /// False once the backend has failed and has to be loaded again.
    fn usable(&self) -> bool {
        true
    }
}
pub struct Worker {
    child: Child,
    input: ChildStdin,
    rx: Receiver<String>,
    id: u64,
    /// Last request the process has replied to.
    answered: u64,
    usable: bool,
    pub info: serde_json::Value,
}
impl Worker {
    /// Whether the process is still there.
    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
    pub fn start(s: &Settings, c: &AtomicBool) -> Result<Self> {
        check(c)?;
        // A bare `python` would start whatever Windows finds, often only a link to its store.
        if packaged() && !Path::new(s.python_executable()).is_file() {
            bail!(install_hint("Python", true));
        }
        fs::create_dir_all(".cache")?;
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(".cache/worker.log")?;
        let mut child = command(s.python_executable())
            .arg("-u")
            .arg(&s.worker)
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log))
            .spawn()
            .with_context(|| install_hint("Python", packaged()))?;
        let input = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut w = Self {
            child,
            input,
            rx,
            id: 0,
            answered: 0,
            usable: true,
            info: serde_json::Value::Null,
        };
        w.info = w.rpc(
            serde_json::json!({"op":"init","model":s.model,"revision":s.revision,"device":s.device,"max_pixels":s.vl_max_pixels,"max_new_tokens":s.vl_max_tokens,"detect":s.detect_text && s.beside_paddle(),"outlined_only":s.outlined_only}),
            c,
            1800,
        )?;
        let _: Capabilities = serde_json::from_value(w.info["capabilities"].clone())
            .context("Invalid OCR capabilities")?;
        Ok(w)
    }
    fn rpc(
        &mut self,
        mut req: serde_json::Value,
        c: &AtomicBool,
        timeout: u64,
    ) -> Result<serde_json::Value> {
        // Every way out except an answer or a first cancellation leaves the process unreliable.
        self.usable = false;
        self.id += 1;
        req["id"] = self.id.into();
        writeln!(self.input, "{req}")?;
        self.input.flush()?;
        let start = Instant::now();
        loop {
            if c.load(Ordering::Relaxed) {
                // Loading the model takes far longer than the one image in progress, so let it
                // finish; the next request drops its answer. If an earlier cancelled image is
                // still unanswered too, the process is stuck.
                if self.id - self.answered == 1 {
                    self.usable = true;
                } else {
                    terminate_process(&mut self.child);
                }
                bail!("Cancelled");
            }
            if start.elapsed() > Duration::from_secs(timeout) {
                terminate_process(&mut self.child);
                bail!("OCR timed out; reload worker");
            }
            match self.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(line) => {
                    let v: serde_json::Value =
                        serde_json::from_str(&line).context("Invalid JSON from OCR worker")?;
                    match v["id"].as_u64() {
                        Some(id) if id == self.id => self.answered = id,
                        Some(id) if self.answered < id && id < self.id => {
                            self.answered = id;
                            continue;
                        }
                        _ => bail!("OCR response ID mismatch"),
                    }
                    if v["ok"] != true {
                        bail!("OCR: {}", v["error"]);
                    }
                    self.usable = true;
                    return Ok(v["result"].clone());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("OCR worker exited unexpectedly")
                }
                Err(_) => {}
            }
        }
    }
}
impl OcrBackend for Worker {
    fn capabilities(&self) -> Capabilities {
        serde_json::from_value(self.info["capabilities"].clone())
            .expect("validated worker capabilities")
    }
    fn identity(&self) -> String {
        format!(
            "{}:{}:{}:worker-v2:{}",
            self.info["model"],
            self.info["revision"],
            self.info["device"],
            sorted_key(&self.info["inference"])
        )
    }
    fn recognize(&mut self, image: &Path, c: &AtomicBool) -> Result<Recognition> {
        Ok(serde_json::from_value(self.rpc(
            serde_json::json!({"op":"ocr","image":fs::canonicalize(image)?}),
            c,
            // A repetition loop plus its block-by-block retry takes ~40s per generation.
            600,
        )?)?)
    }
    fn usable(&self) -> bool {
        self.usable
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = writeln!(self.input, "{{\"id\":0,\"op\":\"shutdown\"}}");
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(300) {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        terminate_process(&mut self.child);
    }
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubtitleLane {
    #[default]
    Single,
    Left,
    Right,
}
impl SubtitleLane {
    pub fn label(self) -> &'static str {
        match self {
            Self::Single => "전체",
            Self::Left => "왼쪽",
            Self::Right => "오른쪽",
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct RegionTrack {
    pub lane: SubtitleLane,
    pub region: Region,
}
impl RegionTrack {
    pub fn split() -> [Self; 2] {
        [
            Self {
                lane: SubtitleLane::Left,
                region: Region {
                    x: 0.02,
                    y: 0.60,
                    w: 0.46,
                    h: 0.38,
                },
            },
            Self {
                lane: SubtitleLane::Right,
                region: Region {
                    x: 0.52,
                    y: 0.60,
                    w: 0.46,
                    h: 0.38,
                },
            },
        ]
    }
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
/// A frame the model could not finish reading. Its row says so.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkippedFrame {
    pub lane: SubtitleLane,
    pub time: f64,
}
pub struct Extraction {
    pub segments: Vec<Segment>,
    pub skipped: Vec<SkippedFrame>,
    /// Whether the check for scenery read as text could tell. None if it was not asked for.
    pub judged: Option<bool>,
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
    format!(
        "출력 길이 상한에 걸린 {}장은 다 읽지 못했습니다. 확인할 시각: {}. 표와 JSON에는 ‘{FAILED_TEXT}’로 남고 ASS·SRT·TXT에는 들어가지 않습니다. 영역을 줄이거나 Paddle의 출력 상한을 올리면 다시 읽을 수 있습니다.",
        skipped.len(),
        times.join(" / ")
    )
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
    let (result, _) = extract_region(v, frames, region, s, ocr, c, progress)?;
    ensure_readable(result).map(|e| e.segments)
}
/// Threads for work on pictures.
pub(crate) fn threads() -> usize {
    thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 8))
}
/// Hands what `make` makes of every item to `take`, in order, while other threads already make
/// the next few.
fn ahead<T: Sync, R: Send>(
    items: &[T],
    make: impl Fn(&T) -> R + Sync,
    mut take: impl FnMut(usize, R) -> Result<()>,
) -> Result<()> {
    let threads = threads();
    let make = &make;
    thread::scope(|scope| {
        let lanes: Vec<_> = (0..threads)
            .map(|first| {
                let (tx, rx) = mpsc::sync_channel(1);
                scope.spawn(move || {
                    for item in items.iter().skip(first).step_by(threads) {
                        // After an error or a cancellation nobody waits for more.
                        if tx.send(make(item)).is_err() {
                            break;
                        }
                    }
                });
                rx
            })
            .collect();
        for index in 0..items.len() {
            let made = lanes[index % threads].recv();
            take(index, made.context("장면을 준비하던 작업이 멈췄습니다.")?)?;
        }
        Ok(())
    })
}
/// The area of a picture the way the model gets to see it, as a PNG and its hash.
fn prepare(frame: &Frame, region: Region, s: &Settings) -> Result<(String, Vec<u8>)> {
    let img = preprocess(region.crop(&image::open(&frame.path)?)?, s);
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png)?;
    let png = png.into_inner();
    Ok((key(&png), png))
}
/// Also returns the picture of the area for every frame.
fn extract_region(
    v: &Video,
    frames: &[Frame],
    region: Region,
    s: &Settings,
    ocr: &mut dyn OcrBackend,
    c: &AtomicBool,
    mut progress: impl FnMut(f32, &[Segment]),
) -> Result<(Extraction, Vec<PathBuf>)> {
    let root = video_cache(v)?;
    let cropdir = root.join("crops");
    let resultdir = root.join("ocr");
    fs::create_dir_all(&cropdir)?;
    fs::create_dir_all(&resultdir)?;
    let mut segments = Vec::new();
    let mut skipped = Vec::new();
    let mut previous: Option<(String, Recognition)> = None;
    let mut crops = Vec::with_capacity(frames.len());
    let identity = ocr.identity();
    let (settings, old_settings) = (s.ocr_cache_settings(), s.old_ocr_cache_settings());
    let make = |frame: &Frame| prepare(frame, region, s);
    ahead(frames, make, |i, prepared| {
        check(c)?;
        let frame = &frames[i];
        let (hash, png) = prepared?;
        let crop = cropdir.join(format!("{hash}.png"));
        // Not on the other threads: two of them may have the same picture at the same time.
        if fs::read(&crop).map_or(true, |old| old != png) {
            write_atomic(&crop, &png)?;
        }
        crops.push(crop.clone());
        let cached = |settings: &str| {
            let id = key(format!("{identity}:{hash}:{settings}").as_bytes());
            resultdir.join(format!("{id}.json"))
        };
        let (cache, old_cache) = (cached(&settings), cached(&old_settings));
        // A failure is tried again: the text detector may have been installed since.
        let read = |path: &Path| read_cache(path).filter(|r: &Recognition| !has_failed(&r.text));
        let same = previous
            .take()
            .filter(|(h, r)| *h == hash && (s.fast || has_failed(&r.text)));
        let r = if let Some((_, r)) = same {
            r
        } else if let Some(r) = read(&cache) {
            r
        } else {
            let r = match read(&old_cache) {
                Some(r) => r,
                None => ocr.recognize(&crop, c)?,
            };
            check(c)?;
            if !has_failed(&r.text) {
                write_atomic(&cache, &serde_json::to_vec(&r)?)?;
            }
            r
        };
        if has_failed(&r.text) {
            skipped.push(SkippedFrame {
                lane: SubtitleLane::Single,
                time: frame.time,
            });
        }
        previous = Some((hash, r.clone()));
        // Some files claim to be shorter than the time of their last picture.
        let end = match frames.get(i + 1) {
            Some(next) => next.time,
            None if v.duration > frame.time => v.duration,
            None => frame.time + 1. / s.fps as f64,
        };
        aggregate(&mut segments, r, frame.time, end, frame.path.clone(), crop);
        if i + 1 < frames.len() {
            progress((i + 1) as f32 / frames.len() as f32, &segments);
        }
        Ok(())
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
/// Decode once; each ROI is recognized serially using the same resident model. `progress` gets
/// the share that is done and the rows so far every `REPORT_EVERY`, and at the end of each area.
pub fn extract_tracks(
    v: &Video,
    frames: &[Frame],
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
    // Reading colours comes last and takes a small part of the time.
    let ocr_share = if s.colors || s.doubts { 0.95 } else { 1. };
    let mut reported = Instant::now();
    for (index, track) in tracks.iter().enumerate() {
        check(c)?;
        let (part, seen) = extract_region(v, frames, track.region, s, ocr, c, |p, current| {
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
        // What the model saw is a fraction of the whole picture, but only good if unchanged.
        let picture = |track: usize, frame: usize| match s.changes_pictures() {
            false => image::open(&crops[track][frame]).ok(),
            true => {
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
pub fn validate_segments(segments: &[Segment]) -> Result<()> {
    for s in segments {
        if !s.start.is_finite() || !s.end.is_finite() || s.start < 0. || s.end <= s.start {
            bail!("Invalid subtitle time range");
        }
    }
    Ok(())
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

pub mod playback;
pub mod regions;

pub mod guide;

pub mod temporal;

pub mod ass;

pub mod font;

pub mod batch;

pub mod translate;

pub mod ai;
pub mod ai_translate;

pub mod history;

pub mod color;
pub mod doubt;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stored_results_are_found_whatever_the_order_of_fields() {
        // What versions up to 0.2.0 wrote, which had the fields sorted.
        let expected = "c69465dd2e38d6f4300059e8501e93b2e35c069d1989a7164bd2fa9e0418fdd3";
        for text in [
            r#"{"b":{"z":1,"a":[{"y":true,"x":"글"}]},"a":2.5}"#,
            r#"{"a":2.5,"b":{"a":[{"x":"글","y":true}],"z":1}}"#,
        ] {
            let value = serde_json::from_str(text).unwrap();
            assert_eq!(sorted_key(&value), expected);
        }
    }
    #[test]
    fn a_missing_program_names_a_way_to_get_it() {
        let packaged = install_hint("FFmpeg", true);
        assert!(packaged.contains(INSTALLER));
        assert!(!install_hint("FFmpeg", false).contains(INSTALLER));
        // The app looks for the installer by this name, so the package must use it too.
        assert!(Path::new("packaging").join(INSTALLER).is_file());
        assert!(include_str!("../scripts/package.ps1").contains(INSTALLER));
        // This is the source folder, not a packaged app.
        assert!(!super::packaged());
    }
}
