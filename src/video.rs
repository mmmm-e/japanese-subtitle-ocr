//! Looks into videos and takes the frames for OCR out of them.
use crate::{
    cache::{key, read_cache, write_atomic},
    process::{capture, capture_all, command, terminate_process},
    timing::Strip,
    RegionTrack, Settings,
};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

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
/// The same from one of several, by the name behind its `@`.
fn shown_by(line: &str) -> Option<(String, f64)> {
    let name = line.split("[showinfo@").nth(1)?.split([' ', ']']).next()?;
    Some((name.into(), shown_time(line)?))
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
    sample_with(v, s, &[], c, &mut |_| {})
}
/// Like `sample`, and also gets what it takes to correct the times of subtitles in these areas.
pub fn sample_for(
    v: &Video,
    tracks: &[RegionTrack],
    s: &Settings,
    c: &AtomicBool,
) -> Result<Vec<Frame>> {
    sample_into(v, tracks, s, c, &mut |_| {})
}
/// Like `sample_for`, and hands on every frame as soon as its picture is there.
pub(crate) fn sample_into(
    v: &Video,
    tracks: &[RegionTrack],
    s: &Settings,
    c: &AtomicBool,
    found: &mut dyn FnMut(Frame),
) -> Result<Vec<Frame>> {
    let strips = match s.fit_times {
        true => strips(v, tracks, s)?,
        false => Vec::new(),
    };
    sample_with(v, s, &strips, c, found)
}
fn frame_folder(v: &Video, s: &Settings) -> Result<PathBuf> {
    Ok(video_cache(v)?.join(format!("frames-{}-pts-v1", s.fps)))
}
/// The small pictures that belong to these areas. They live and die with the frames.
pub(crate) fn strips(v: &Video, tracks: &[RegionTrack], s: &Settings) -> Result<Vec<Strip>> {
    let dir = frame_folder(v, s)?;
    let strips = tracks.iter().map(|t| {
        t.region.check()?;
        Ok(Strip::new(&dir, t.region, v))
    });
    strips.collect()
}
fn sample_with(
    v: &Video,
    s: &Settings,
    strips: &[Strip],
    c: &AtomicBool,
    found: &mut dyn FnMut(Frame),
) -> Result<Vec<Frame>> {
    let mut frames = Vec::new();
    sample_from_first(v, s, strips, c, &mut |mut frame| {
        frame.time += v.delay;
        frames.push(frame.clone());
        found(frame);
    })?;
    Ok(frames)
}
/// Times count from the first picture; the cached manifest stores them this way.
fn sample_from_first(
    v: &Video,
    s: &Settings,
    strips: &[Strip],
    c: &AtomicBool,
    found: &mut dyn FnMut(Frame),
) -> Result<()> {
    let dir = frame_folder(v, s)?;
    fs::create_dir_all(&dir)?;
    let manifest = dir.join("manifest.json");
    let known = read_cache::<Vec<Frame>>(&manifest).filter(|f| f.iter().all(|f| f.path.exists()));
    let missing: Vec<_> = strips.iter().filter(|s| !s.ready()).collect();
    let wanted = known.is_none();
    known.into_iter().flatten().for_each(&mut *found);
    if !wanted && missing.is_empty() {
        return Ok(());
    }
    // FFmpeg rewrites files in place; a stale list must not vouch for them.
    let stale = wanted.then_some(&manifest);
    for list in stale.into_iter().chain(missing.iter().map(|s| &s.times)) {
        if list.exists() {
            fs::remove_file(list)?;
        }
    }
    let picture = |index: usize| dir.join(format!("{:08}.png", index + 1));
    if wanted {
        // What a cancelled run left behind would look like pictures that are ready.
        for old in fs::read_dir(&dir)? {
            let old = old?.path();
            if old.extension().is_some_and(|e| e == "png") {
                fs::remove_file(old)?;
            }
        }
    }
    // The video is decoded once for everything that is needed. All of it must be one graph:
    // separate ones run at the same time, and what they report gets mixed up within a line.
    let mut branches = Vec::new();
    if wanted {
        let apart = 1. / s.fps as f64;
        branches.push(format!(
            "select='isnan(prev_selected_t)+gte(t-prev_selected_t,{apart})',showinfo@frames"
        ));
    }
    for (i, strip) in missing.iter().enumerate() {
        branches.push(format!("{},showinfo@strip{i}", strip.filters()));
    }
    let mut graph = format!("[0:v:0]setpts=PTS-STARTPTS,split={}", branches.len());
    graph.extend((0..branches.len()).map(|i| format!("[in{i}]")));
    for (i, branch) in branches.iter().enumerate() {
        graph += &format!(";[in{i}]{branch}[out{i}]");
    }
    let mut cmd = command(&s.ffmpeg);
    cmd.args(["-hide_banner", "-y", "-i"])
        .arg(&v.path)
        .args(["-filter_complex", &graph]);
    let mut outputs = (0..branches.len()).map(|i| format!("[out{i}]"));
    if wanted {
        cmd.arg("-map").args(outputs.next());
        cmd.args(["-fps_mode", "vfr"])
            // The same pixels for a little more disk space, written several times faster.
            .args(["-compression_level", "1", "-pred", "up"])
            .arg(dir.join("%08d.png"));
    }
    for (strip, output) in missing.iter().zip(outputs) {
        cmd.args(["-map", &output, "-fps_mode", "passthrough"])
            .args(["-f", "rawvideo"])
            .arg(&strip.pixels);
    }
    // showinfo stderr is captured separately to preserve source PTS rather than frame-index timing.
    let mut child = cmd.stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut tail = String::new();
        // FFmpeg echoes container tags verbatim, and Japanese files may hold Shift-JIS there.
        for l in BufReader::new(stderr)
            .split(b'\n')
            .map_while(std::result::Result::ok)
        {
            let l = String::from_utf8_lossy(&l).into_owned();
            if let Some(shown) = shown_by(&l) {
                let _ = tx.send(shown);
            }
            tail = l;
        }
        tail
    });
    let start = Instant::now();
    let mut times: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut frames: Vec<Frame> = Vec::new();
    let status = loop {
        if c.load(Ordering::Relaxed) || start.elapsed() > Duration::from_secs(86400) {
            terminate_process(&mut child);
            let _ = reader.join();
            bail!("Cancelled or decode timeout");
        }
        if let Some(s) = child.try_wait()? {
            break s;
        }
        for (name, time) in rx.try_iter() {
            times.entry(name).or_default().push(time);
        }
        let times = times.get("frames").map_or(&[][..], |t| t);
        // FFmpeg writes one after the other, so a picture is whole once the next one is there.
        while frames.len() < times.len() && picture(frames.len() + 1).exists() {
            let (time, path) = (times[frames.len()], picture(frames.len()));
            frames.push(Frame { time, path });
            found(frames[frames.len() - 1].clone());
        }
        thread::sleep(Duration::from_millis(20));
    };
    let tail = reader.join().unwrap_or_default();
    for (name, time) in rx.try_iter() {
        times.entry(name).or_default().push(time);
    }
    if !status.success() {
        bail!("FFmpeg: {tail}");
    }
    for (i, strip) in missing.iter().enumerate() {
        strip.save_times(times.remove(&format!("strip{i}")).unwrap_or_default())?;
    }
    if !wanted {
        return Ok(());
    }
    let handed_on = frames.len();
    let times = times.remove("frames").unwrap_or_default();
    let rest = times.into_iter().enumerate().skip(handed_on);
    frames.extend(rest.map(|(i, time)| Frame {
        time,
        path: picture(i),
    }));
    if frames.is_empty() || frames.iter().any(|f| !f.path.exists()) {
        bail!("Frame/PTS manifest mismatch");
    }
    write_atomic(&manifest, &serde_json::to_vec(&frames)?)?;
    frames.drain(handed_on..).for_each(found);
    Ok(())
}
