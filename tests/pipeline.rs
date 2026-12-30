use japanese_subtitle_ocr::*;
use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
struct Mock {
    calls: usize,
}
impl OcrBackend for Mock {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            input: "cropped_text_image".into(),
            gpu: false,
            confidence: false,
            max_concurrency: 1,
            internal_grayscale: false,
            multiline_reliable: false,
        }
    }
    fn identity(&self) -> String {
        "mock-v1".into()
    }
    fn recognize(&mut self, _: &Path, _: &AtomicBool) -> anyhow::Result<Recognition> {
        self.calls += 1;
        Ok(Recognition {
            text: if self.calls <= 2 {
                "今日は楽しかった！"
            } else {
                "また明日！"
            }
            .into(),
            elapsed_ms: 1.,
            confidence: None,
            model: "mock".into(),
            revision: "v1".into(),
            device: "cpu".into(),
        })
    }
}
#[test]
fn mock_video_to_srt_and_cache() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join("한글 경로 空白");
    std::fs::create_dir(&dir)?;
    let path = dir.join("字幕 video.mkv");
    let cancel = AtomicBool::new(false);
    let mut cmd = command("ffmpeg");
    cmd.args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=320x180:rate=12:duration=1.5",
        "-c:v",
        "ffv1",
    ])
    .arg(&path);
    capture(cmd, &cancel, std::time::Duration::from_secs(30))?;
    let s = Settings {
        fps: 2,
        // The answers belong to the pictures in their order.
        skip_same: false,
        ..Default::default()
    };
    let v = probe(&path, &s, &cancel)?;
    let frames = sample(&v, &s, &cancel)?;
    assert_eq!(frames.len(), 3);
    assert!((frames[1].time - 0.5).abs() < 0.01);
    assert_eq!(sample(&v, &s, &cancel)?.len(), 3);
    let mut mock = Mock { calls: 0 };
    let rows = pipeline(
        &v,
        &frames,
        Region::default(),
        &s,
        &mut mock,
        &cancel,
        |_, _| {},
    )?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].observations, 2);
    assert_eq!(rows[0].end, rows[1].start);
    let out = dir.join("日本語.srt");
    export(&out, &rows)?;
    let text = std::fs::read_to_string(out)?;
    assert!(text.contains("00:00:00,000 --> 00:00:01,000"));
    assert!(text.contains("今日は楽しかった！"));
    let mut again = Mock { calls: 0 };
    let cached = pipeline(
        &v,
        &frames,
        Region::default(),
        &s,
        &mut again,
        &cancel,
        |_, _| {},
    )?;
    assert_eq!(again.calls, 0);
    assert_eq!(cached.len(), rows.len());
    // Damaged cache files (interrupted write) are rebuilt instead of failing forever.
    std::fs::write(frames[0].path.with_file_name("manifest.json"), "[{")?;
    assert_eq!(sample(&v, &s, &cancel)?.len(), 3);
    let root = video_cache(&v)?;
    for name in ["ocr", "crops"] {
        for entry in std::fs::read_dir(root.join(name))? {
            std::fs::write(entry?.path(), "")?;
        }
    }
    let mut repaired = Mock { calls: 0 };
    let rebuilt = pipeline(
        &v,
        &frames,
        Region::default(),
        &s,
        &mut repaired,
        &cancel,
        |_, _| {},
    )?;
    assert_eq!(repaired.calls, mock.calls);
    assert_eq!(rebuilt.len(), rows.len());
    assert!(image::open(&rebuilt[0].crop).is_ok());
    export(&dir.join("out.json"), &rows)?;
    export(&dir.join("out.txt"), &rows)?;
    Ok(())
}
#[test]
fn roi_clamps_and_rejects_nan() {
    let img = image::DynamicImage::new_rgb8(100, 50);
    let r = Region {
        x: 0.9,
        y: 0.9,
        w: 0.5,
        h: 0.5,
    };
    let c = r.crop(&img).unwrap();
    assert_eq!((c.width(), c.height()), (10, 5));
    assert!(Region { x: f32::NAN, ..r }.crop(&img).is_err());
}
#[test]
fn timestamp_rounding() {
    assert_eq!(timestamp(3599.9996), "01:00:00,000");
    assert_eq!(timestamp(-1.), "00:00:00,000");
}
#[test]
fn cancellation() {
    assert!(check(&AtomicBool::new(true)).is_err());
}
#[test]
fn different_text_never_fuzzy_merges() {
    let mut rows = Vec::new();
    let r = Recognition {
        text: "今日は".into(),
        elapsed_ms: 1.,
        confidence: None,
        model: "mock".into(),
        revision: "v1".into(),
        device: "cpu".into(),
    };
    aggregate(&mut rows, r.clone(), 0., 1., "a".into(), "b".into());
    aggregate(
        &mut rows,
        Recognition {
            text: "今曰は".into(),
            ..r
        },
        1.,
        2.,
        "a".into(),
        "b".into(),
    );
    assert_eq!(rows.len(), 2);
}
/// Answers in order; `None` is an image the model could not finish.
struct Scripted(Vec<Option<&'static str>>);
impl OcrBackend for Scripted {
    fn capabilities(&self) -> Capabilities {
        Mock { calls: 0 }.capabilities()
    }
    fn identity(&self) -> String {
        "scripted-v1".into()
    }
    fn recognize(&mut self, _: &Path, _: &AtomicBool) -> anyhow::Result<Recognition> {
        let text = self.0.remove(0).unwrap_or(FAILED_TEXT);
        if text == "crash" {
            anyhow::bail!("CUDA out of memory");
        }
        Ok(Recognition {
            text: text.into(),
            elapsed_ms: 1.,
            confidence: None,
            model: "mock".into(),
            revision: "v1".into(),
            device: "cpu".into(),
        })
    }
}
fn clip(path: &Path, args: &[&str]) -> anyhow::Result<()> {
    let mut cmd = command("ffmpeg");
    cmd.args(["-v", "error", "-f", "lavfi", "-i"])
        .arg("testsrc=size=320x180:rate=12:duration=1.5")
        .args(args)
        .arg(path);
    capture(
        cmd,
        &AtomicBool::new(false),
        std::time::Duration::from_secs(30),
    )?;
    Ok(())
}
#[test]
fn one_unreadable_frame_is_marked_and_reported() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("video.mkv");
    clip(&path, &["-c:v", "ffv1"])?;
    let cancel = AtomicBool::new(false);
    let s = Settings {
        fps: 2,
        // The answers belong to the pictures in their order.
        skip_same: false,
        ..Default::default()
    };
    let v = probe(&path, &s, &cancel)?;
    let frames = sample(&v, &s, &cancel)?;
    let track = [RegionTrack {
        lane: SubtitleLane::Single,
        region: Region::default(),
    }];
    let run = |answers: Vec<Option<&'static str>>| {
        extract_tracks(
            &v,
            &frames,
            &track,
            &s,
            &mut Scripted(answers),
            &cancel,
            |_, _| {},
        )
    };
    // Nothing readable at all must not look like a finished, empty subtitle file.
    assert!(run(vec![None, None, None]).is_err());
    let result = run(vec![Some("一"), None, Some("三")])?;
    let texts: Vec<_> = result.segments.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(texts, ["一", FAILED_TEXT, "三"]);
    assert_eq!(result.segments[0].end, frames[1].time);
    assert_eq!(
        result.skipped,
        [SkippedFrame {
            lane: SubtitleLane::Single,
            time: frames[1].time
        }]
    );
    assert!(skipped_notice(&result.skipped).contains("00:00:00,500"));
    // It was not cached, so another run retries it and only it.
    let retried = run(vec![Some("二")])?;
    assert_eq!(retried.segments.len(), 3);
    assert!(retried.skipped.is_empty());
    Ok(())
}
#[test]
fn other_ocr_errors_still_stop_extraction() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("video.mkv");
    clip(&path, &["-c:v", "ffv1"])?;
    let cancel = AtomicBool::new(false);
    let s = Settings {
        fps: 2,
        ..Default::default()
    };
    let v = probe(&path, &s, &cancel)?;
    let frames = sample(&v, &s, &cancel)?;
    let error = pipeline(
        &v,
        &frames,
        Region::default(),
        &s,
        &mut Scripted(vec![Some("一"), Some("crash")]),
        &cancel,
        |_, _| {},
    )
    .unwrap_err();
    assert!(error.to_string().contains("out of memory"));
    Ok(())
}
#[test]
fn shift_jis_metadata_does_not_hide_frame_times() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("video.avi");
    clip(&path, &["-metadata", "title=TITLE-ABCD", "-c:v", "mpeg4"])?;
    // Same length, so the container stays intact: "日本語字幕" in Shift-JIS.
    let mut bytes = std::fs::read(&path)?;
    let at = bytes
        .windows(10)
        .position(|w| w == b"TITLE-ABCD")
        .expect("title tag");
    bytes[at..at + 10].copy_from_slice(b"\x93\xfa\x96\x7b\x8c\xea\x8e\x9a\x96\x8b");
    std::fs::write(&path, bytes)?;
    let cancel = AtomicBool::new(false);
    let s = Settings {
        fps: 2,
        ..Default::default()
    };
    let v = probe(&path, &s, &cancel)?;
    assert_eq!(sample(&v, &s, &cancel)?.len(), 3);
    Ok(())
}
#[test]
fn one_unreadable_region_does_not_discard_the_other() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("video.mkv");
    clip(&path, &["-c:v", "ffv1"])?;
    let cancel = AtomicBool::new(false);
    let s = Settings {
        fps: 2,
        ..Default::default()
    };
    let v = probe(&path, &s, &cancel)?;
    let frames = sample(&v, &s, &cancel)?;
    let run = |tracks: &[RegionTrack], answers: Vec<Option<&'static str>>| {
        extract_tracks(
            &v,
            &frames,
            tracks,
            &s,
            &mut Scripted(answers),
            &cancel,
            |_, _| {},
        )
    };
    // One blank scene among unreadable ones is still a video without usable subtitles.
    let error = run(&RegionTrack::split()[..1], vec![Some(""), None, None])
        .err()
        .expect("nothing usable");
    assert!(error.is::<Unreadable>());
    let result = run(
        &RegionTrack::split(),
        vec![None, None, Some("右"), Some("右"), Some("右")],
    )?;
    let read = result.segments.iter().filter(|r| r.text == "右");
    assert!(read.map(|r| r.lane).eq([SubtitleLane::Right]));
    assert_eq!(result.skipped.len(), 2);
    assert!(result.skipped.iter().all(|f| f.lane == SubtitleLane::Left));
    Ok(())
}
/// Sound from 0 s, pictures from 1 s.
fn late_clip(path: &Path) -> anyhow::Result<()> {
    let mut cmd = command("ffmpeg");
    cmd.args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=4"])
        .args(["-itsoffset", "1", "-f", "lavfi", "-i"])
        .arg("testsrc=size=160x90:rate=10:duration=3")
        .args(["-map", "0:a", "-map", "1:v", "-c:v", "libx264", "-g", "5"])
        .args(["-pix_fmt", "yuv420p", "-c:a", "aac"])
        .arg(path);
    capture(
        cmd,
        &AtomicBool::new(false),
        std::time::Duration::from_secs(30),
    )?;
    Ok(())
}
#[test]
fn late_pictures_are_timed_on_the_clock_players_use() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let cancel = AtomicBool::new(false);
    let s = Settings {
        fps: 2,
        ..Default::default()
    };
    // FFmpeg restarts the clock at the first picture for TS only, whose clock starts at 1.4 s.
    for name in ["late.mkv", "late.mp4", "late.ts"] {
        let path = temp.path().join(name);
        late_clip(&path)?;
        let v = probe(&path, &s, &cancel)?;
        assert!((v.delay - 1.).abs() < 0.05, "{name}: {}", v.delay);
        // The second round reads the cached manifest.
        for _ in 0..2 {
            let frames = sample(&v, &s, &cancel)?;
            assert_eq!(frames.len(), 6, "{name}");
            assert!((frames[0].time - v.delay).abs() < 0.001, "{name}");
            for frame in &frames {
                assert_eq!(
                    image::open(&frame.path)?.to_rgb8(),
                    preview(&v, frame.time, &s, &cancel)?.to_rgb8(),
                    "{name} at {}",
                    frame.time
                );
            }
        }
    }
    Ok(())
}
#[test]
fn last_subtitle_ends_after_it_starts_even_if_the_file_claims_to_be_shorter() -> anyhow::Result<()>
{
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("video.mkv");
    clip(&path, &["-c:v", "ffv1"])?;
    let cancel = AtomicBool::new(false);
    let s = Settings {
        fps: 2,
        ..Default::default()
    };
    let mut v = probe(&path, &s, &cancel)?;
    assert_eq!(v.delay, 0.);
    let frames = sample(&v, &s, &cancel)?;
    v.duration = 0.9;
    let mut mock = Mock { calls: 0 };
    let region = Region::default();
    let rows = pipeline(&v, &frames, region, &s, &mut mock, &cancel, |_, _| {})?;
    assert_eq!(rows.last().unwrap().end, 1.5);
    Ok(())
}
#[test]
fn unrelated_settings_and_old_cache_files_keep_ocr_results() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("video.mkv");
    clip(&path, &["-c:v", "ffv1"])?;
    let cancel = AtomicBool::new(false);
    let base = Settings {
        fps: 2,
        skip_same: false,
        ..Default::default()
    };
    let v = probe(&path, &base, &cancel)?;
    let calls = |s: &Settings| -> anyhow::Result<usize> {
        let frames = sample(&v, s, &cancel)?;
        let mut mock = Mock { calls: 0 };
        let region = Region::default();
        pipeline(&v, &frames, region, s, &mut mock, &cancel, |_, _| {})?;
        Ok(mock.calls)
    };
    assert_eq!(calls(&base)?, 3);
    // Move the results to the names an earlier version of the app gave them. It did not know
    // of skipping.
    let earlier = Settings {
        skip_same: true,
        ..base.clone()
    };
    let root = video_cache(&v)?;
    let results: Vec<PathBuf> = std::fs::read_dir(root.join("ocr"))?
        .map(|e| Ok(e?.path()))
        .collect::<std::io::Result<_>>()?;
    assert_eq!(results.len(), 3);
    for crop in std::fs::read_dir(root.join("crops"))? {
        let crop = crop?.path();
        let hash = crop.file_stem().unwrap().to_str().unwrap();
        let name = |settings: &str| {
            let id = key(format!("mock-v1:{hash}:{settings}").as_bytes());
            root.join("ocr").join(format!("{id}.json"))
        };
        std::fs::rename(
            name(&base.ocr_cache_settings()),
            name(&serde_json::to_string(&earlier)?),
        )?;
    }
    assert_eq!(calls(&base)?, 0, "results of the earlier version");
    let changed = Settings {
        fast: true,
        merge_similar: false,
        vl_max_tokens: 256,
        ffmpeg: "ffmpeg".into(),
        ffprobe: "other-ffprobe".into(),
        ..base.clone()
    };
    assert_eq!(calls(&changed)?, 0);
    // Twice the frame rate reads only the frames in between.
    let denser = Settings {
        fps: 4,
        ..base.clone()
    };
    assert_eq!(calls(&denser)?, 3);
    // Preprocessing and the runtime do change what is recognized.
    let gray = Settings {
        gray: true,
        ..base.clone()
    };
    assert_eq!(calls(&gray)?, 3);
    let runtime = Settings {
        python: "other-python".into(),
        ..base
    };
    assert_eq!(calls(&runtime)?, 3);
    Ok(())
}
#[test]
fn blank_lines_inside_a_subtitle_do_not_break_srt() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let recognition = |text: &str| Recognition {
        text: text.into(),
        elapsed_ms: 1.,
        confidence: None,
        model: "mock".into(),
        revision: "v1".into(),
        device: "cpu".into(),
    };
    let texts = ["一\n\n\n二", "\n三\r\n\r\n\r\n四\n", "五\n　\n \n六", "七"];
    let mut rows = Vec::new();
    for (i, text) in texts.iter().enumerate() {
        let (start, frame) = (i as f64, PathBuf::from("a"));
        aggregate(
            &mut rows,
            recognition(text),
            start,
            start + 1.,
            frame.clone(),
            frame,
        );
    }
    let path = temp.path().join("out.srt");
    export(&path, &rows)?;
    let srt = std::fs::read_to_string(&path)?;
    let entries: Vec<_> = srt.trim_end().split("\n\n").collect();
    let read: Vec<_> = entries
        .iter()
        .map(|e| e.splitn(3, '\n').nth(2).unwrap())
        .collect();
    assert_eq!(read, ["一\n二", "三\n四", "五\n六", "七"]);
    Ok(())
}
#[test]
fn region_edits_stay_inside_the_picture_at_every_edge() {
    let inside = |r: Region| {
        for (at, size) in [(r.x, r.w), (r.y, r.h)] {
            assert!(at >= 0. && size >= 0.0049, "{r:?}");
            assert!(at + size <= 1.0001, "{r:?}");
        }
    };
    // Tiny regions in the corner used to stop the app when resized or moved.
    let corner = Region::between((1., 1.), (0.9999, 0.9999));
    inside(corner);
    for step in -20..=20 {
        let d = step as f32 / 10.;
        inside(corner.resized(d, -d));
        inside(corner.moved(d, -d));
        inside(Region::between((0., 0.), (1., 1.)).moved(d, d));
        for at in 0..=200 {
            let at = at as f32 / 200.;
            let r = Region::between((at, 1. - at), (1., 0.));
            inside(r);
            inside(r.resized(d, d));
            inside(r.moved(d, d));
            inside(r.moved(d, d).resized(d, -d));
        }
    }
    let r = Region {
        x: 0.2,
        y: 0.3,
        w: 0.4,
        h: 0.2,
    };
    let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-5, "{a} {b}");
    let (m, z) = (r.moved(0.1, -0.1), r.resized(0.1, 0.1));
    near(m.x, 0.3);
    near(m.y, 0.2);
    near(m.w, 0.4);
    near(z.w, 0.5);
    near(z.h, 0.3);
    near(z.x, 0.2);
    let drawn = Region::between((0.8, 0.2), (0.3, 0.6));
    near(drawn.x, 0.3);
    near(drawn.y, 0.2);
    near(drawn.w, 0.5);
    near(drawn.h, 0.4);
}
#[test]
fn a_long_video_reports_now_and_then_and_ends_with_every_row() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("video.mkv");
    clip(&path, &["-c:v", "ffv1"])?;
    let c = AtomicBool::new(false);
    let s = Settings {
        colors: false,
        ..Default::default()
    };
    let mut v = probe(&path, &s, &c)?;
    // Two pictures that take turns, for as many subtitles as there are frames.
    let picture = |name: &str, shade: u8| -> anyhow::Result<PathBuf> {
        let path = temp.path().join(name);
        image::RgbImage::from_pixel(16, 16, image::Rgb([shade; 3])).save(&path)?;
        Ok(path)
    };
    let pictures = [picture("a.png", 0)?, picture("b.png", 255)?];
    let frames: Vec<_> = (0..3000)
        .map(|i| Frame {
            time: i as f64,
            path: pictures[i % 2].clone(),
        })
        .collect();
    v.duration = 3000.;
    let track = RegionTrack {
        lane: SubtitleLane::Single,
        region: Region::default(),
    };
    let start = std::time::Instant::now();
    let (mut reports, mut last) = (0, (0., 0));
    // The third reading differs from the first two, so that neighbours never match.
    let mut mock = Mock { calls: 1 };
    let result = extract_tracks(&v, &frames, &[track], &s, &mut mock, &c, |p, rows| {
        reports += 1;
        assert!(p >= last.0);
        last = (p, rows.len());
    })?;
    let expected = start.elapsed().as_millis() / 300 + 1;
    assert!(reports <= expected, "{reports} reports, not {expected}");
    assert_eq!(result.segments.len(), 3000);
    assert_eq!(last, (1., 3000));
    Ok(())
}
#[test]
fn deleting_the_frames_keeps_everything_that_was_read() -> anyhow::Result<()> {
    use std::fs;
    let temp = tempfile::tempdir()?;
    let c = AtomicBool::new(false);
    let settings = |fps| Settings {
        fps,
        colors: false,
        ..Default::default()
    };
    let s = settings(2);
    let open = |name: &str| -> anyhow::Result<Video> {
        let path = temp.path().join(name);
        clip(&path, &["-c:v", "ffv1"])?;
        probe(&path, &s, &c)
    };
    let (v, other) = (open("video.mkv")?, open("other.mkv")?);
    let track = RegionTrack {
        lane: SubtitleLane::Single,
        region: Region::default(),
    };
    let read = |calls: &mut Mock| -> anyhow::Result<Vec<Segment>> {
        let frames = sample(&v, &s, &c)?;
        Ok(extract_tracks(&v, &frames, &[track], &s, calls, &c, |_, _| {})?.segments)
    };
    let mut mock = Mock { calls: 0 };
    let before = read(&mut mock)?;
    assert!(mock.calls > 0);
    // Another frame rate and another video, as if those had been cancelled.
    sample(&v, &settings(1), &c)?;
    let others = sample(&other, &s, &c)?;
    let cache = video_cache(&v)?;
    let list = |dir: &str| -> Vec<PathBuf> {
        let found = fs::read_dir(cache.join(dir)).into_iter().flatten();
        let mut found: Vec<_> = found.map(|e| e.unwrap().path()).collect();
        found.sort();
        found
    };
    let (crops, results) = (list("crops"), list("ocr"));
    assert!(!crops.is_empty() && !results.is_empty());
    // A folder of someone else behind a link is not ours to empty.
    let precious = temp.path().join("precious");
    fs::create_dir(&precious)?;
    fs::write(precious.join("keep.txt"), "keep")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&precious, cache.join("frames-link"))?;
    fs::write(cache.join("frames-note.txt"), "a file")?;
    let held: u64 = ["frames-1-pts-v1", "frames-2-pts-v1"]
        .iter()
        .flat_map(|d| list(d))
        .filter(|p| p.extension().is_some_and(|e| e == "png"))
        .map(|p| p.metadata().unwrap().len())
        .sum();
    assert_eq!(delete_frames(&v)?, held);
    assert!(!cache.join("frames-1-pts-v1").exists());
    assert!(!cache.join("frames-2-pts-v1").exists());
    assert!(precious.join("keep.txt").exists() && cache.join("frames-note.txt").exists());
    assert_eq!((list("crops"), list("ocr")), (crops, results));
    assert!(v.path.exists() && others.iter().all(|f| f.path.exists()));
    assert_eq!(delete_frames(&v)?, 0, "nothing left");
    // Stored pictures still serve the rows, and nothing is read again.
    assert!(before.iter().all(|r| r.crop.exists()));
    let mut again = Mock { calls: 0 };
    let after = read(&mut again)?;
    assert_eq!(again.calls, 0);
    let rows = |rows: &[Segment]| -> Vec<_> {
        rows.iter()
            .map(|r| (r.start, r.end, r.text.clone(), r.crop.clone()))
            .collect()
    };
    assert_eq!(rows(&after), rows(&before));
    #[cfg(unix)]
    fs::remove_file(cache.join("frames-link"))?;
    Ok(())
}
#[test]
fn deleting_the_frames_is_a_setting_that_keeps_old_results_valid() -> anyhow::Result<()> {
    let s = Settings::default();
    assert!(s.drop_frames);
    assert!(!serde_json::to_string(&s)?.contains("drop_frames"));
    let keep = Settings {
        drop_frames: false,
        ..s.clone()
    };
    let json = serde_json::to_vec(&keep)?;
    assert!(!Settings::from_json_bytes(&json)?.drop_frames);
    assert_eq!(keep.ocr_cache_settings(), s.ocr_cache_settings());
    assert_eq!(keep.worker_signature(), s.worker_signature());
    Ok(())
}
#[test]
fn files_follow_the_times_even_if_the_table_does_not() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let row = |start: f64, text: &str| -> anyhow::Result<Segment> {
        Ok(serde_json::from_value(serde_json::json!({
            "start": start, "end": start + 1., "text": text, "model": "m", "revision": "r",
            "review": false, "frame": "f", "crop": "c", "elapsed_ms": 0., "confidence": null,
            "observations": 1
        }))?)
    };
    // The start of the first row was moved behind the others.
    let rows = [row(9., "三")?, row(1., "一")?, row(5., "二")?];
    for kind in ["srt", "txt", "ass", "json"] {
        let path = dir.path().join("out").with_extension(kind);
        export(&path, &rows)?;
        let text = std::fs::read_to_string(&path)?;
        let at = |word| text.find(word).unwrap();
        assert!(at("一") < at("二") && at("二") < at("三"), "{kind}: {text}");
    }
    let srt = std::fs::read_to_string(dir.path().join("out.srt"))?;
    assert!(srt.starts_with("1\n00:00:01,000"), "{srt}");
    assert_eq!(rows[0].text, "三", "the table stays as it is");
    Ok(())
}
#[test]
fn a_slip_in_the_settings_is_reported_and_kept() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("settings.json");
    assert_eq!(Settings::load(&path)?.fps, Settings::default().fps);
    let mine = Settings {
        fps: 5,
        ..Default::default()
    };
    mine.save(&path)?;
    assert_eq!(Settings::load(&path)?.fps, 5);
    // Notepad puts a mark in front.
    let mut marked = b"\xef\xbb\xbf".to_vec();
    marked.extend(std::fs::read(&path)?);
    std::fs::write(&path, marked)?;
    assert_eq!(Settings::load(&path)?.fps, 5);
    mine.save(&path)?;
    assert!(!path.with_extension("bak").exists(), "it was fine");
    for slip in ["{\"fps\": 5,}", "{\"fps\": \"many\"}", ""] {
        std::fs::write(&path, slip)?;
        assert!(Settings::load(&path).is_err(), "{slip}");
        mine.save(&path)?;
        assert_eq!(Settings::load(&path)?.fps, 5);
        assert_eq!(std::fs::read_to_string(path.with_extension("bak"))?, slip);
    }
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 2, "no drafts left");
    // Something that cannot be read at all is left alone.
    std::fs::remove_file(&path)?;
    std::fs::create_dir(&path)?;
    assert!(Settings::load(&path).is_err() && mine.save(&path).is_err());
    assert!(path.is_dir());
    Ok(())
}

#[test]
fn the_mark_of_a_failure_stays_out_of_subtitle_files() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let row = |start: f64, text: &str| -> Segment {
        serde_json::from_value(serde_json::json!({
            "start": start, "end": start + 1., "text": text, "model": "m", "revision": "r",
            "review": true, "frame": "", "crop": "", "elapsed_ms": 1., "confidence": null,
            "observations": 1
        }))
        .unwrap()
    };
    let partly = format!("今日は\n{FAILED_TEXT}\n楽しい");
    let rows = [row(0., "一"), row(1., FAILED_TEXT), row(2., &partly)];
    let saved = |format: &str| {
        let path = dir.path().join(format!("a.{format}"));
        export(&path, &rows)?;
        anyhow::Ok(std::fs::read_to_string(path)?)
    };
    for format in ["srt", "txt", "ass"] {
        assert!(!saved(format)?.contains("실패"), "{format}");
    }
    assert_eq!(saved("txt")?, "一\n今日は\n楽しい");
    assert_eq!(saved("srt")?.matches("-->").count(), 2);
    // It is no translation, so the font stays the one for Japanese.
    assert!(saved("ass")?.contains("Yu Gothic"));
    saved("json")?;
    assert_eq!(
        load_results(&dir.path().join("a.json"))?[1].text,
        FAILED_TEXT
    );
    // Nor is there anything to translate.
    let copied = translate::export_text(&rows, true, false);
    assert_eq!(
        copied,
        format!("[1] 一\n[3] 今日は\\N{FAILED_TEXT}\\N楽しい")
    );
    let mapped = translate::map_text(&rows, "하나\n오늘은 즐겁다")?;
    assert_eq!(mapped[1], (2, "오늘은 즐겁다".into()));
    Ok(())
}
