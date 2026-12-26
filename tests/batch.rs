use japanese_subtitle_ocr::{batch::*, *};
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
fn tree() -> anyhow::Result<(tempfile::TempDir, PathBuf, PathBuf)> {
    let t = tempfile::tempdir()?;
    let input = t.path().join("영상 空白");
    let output = t.path().join("자막 保存");
    fs::create_dir(&input)?;
    fs::create_dir(&output)?;
    Ok((t, input, output))
}
fn source(path: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    let mut cmd = command("ffmpeg");
    cmd.args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=96x64:rate=4:duration=1.5",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
    ])
    .arg(path);
    capture(cmd, &AtomicBool::new(false), Duration::from_secs(30))?;
    Ok(())
}
fn request(plan: Plan, skip_existing: bool) -> Request {
    Request {
        plan,
        skip_existing,
        settings: Settings {
            fps: 2,
            ..Default::default()
        },
        tracks: vec![RegionTrack {
            lane: SubtitleLane::Single,
            region: Region {
                x: 0.,
                y: 0.,
                w: 1.,
                h: 1.,
            },
        }],
    }
}
struct Mock {
    calls: Rc<Cell<usize>>,
    stop: Arc<AtomicBool>,
    hard: Arc<AtomicBool>,
    stop_on_first: bool,
    fail: bool,
}
impl OcrBackend for Mock {
    fn identity(&self) -> String {
        "batch-mock-v1".into()
    }
    fn usable(&self) -> bool {
        !self.fail
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            input: "cropped_text_image".into(),
            gpu: false,
            confidence: false,
            max_concurrency: 1,
            internal_grayscale: false,
            multiline_reliable: true,
        }
    }
    fn recognize(&mut self, _: &Path, _: &AtomicBool) -> anyhow::Result<Recognition> {
        self.calls.set(self.calls.get() + 1);
        if self.stop_on_first {
            self.stop.store(true, Ordering::Relaxed);
        }
        if self.fail {
            anyhow::bail!("controlled OCR failure");
        }
        check(&self.hard)?;
        Ok(Recognition {
            text: "今日は楽しかった！".into(),
            elapsed_ms: 1.,
            confidence: None,
            model: "mock".into(),
            revision: "v1".into(),
            device: "cpu".into(),
        })
    }
}
fn mock(
    calls: Rc<Cell<usize>>,
    stop: Arc<AtomicBool>,
    hard: Arc<AtomicBool>,
    stop_on_first: bool,
    fail: bool,
) -> Box<dyn OcrBackend> {
    Box::new(Mock {
        calls,
        stop,
        hard,
        stop_on_first,
        fail,
    })
}
#[test]
fn recursive_paths_exclusions_and_collisions_are_deterministic() -> anyhow::Result<()> {
    let (_temp, input, output) = tree()?;
    fs::create_dir_all(input.join("시즌1"))?;
    fs::create_dir_all(input.join("시즌2"))?;
    for file in [
        "시즌1/01.MP4",
        "시즌2/01.mkv",
        "clip.mp4",
        "clip.mkv",
        "clip.mp4.mp4",
        "not-video.txt",
    ] {
        fs::write(input.join(file), b"fixture")?;
    }
    let nested = input.join("자막출력");
    fs::create_dir(&nested)?;
    fs::write(nested.join("not-input.mp4"), b"fixture")?;
    let cancel = AtomicBool::new(false);
    let plan = scan(&input, &nested, Format::Ass, &cancel)?;
    assert_eq!(plan.items.len(), 5);
    let targets: std::collections::HashSet<_> =
        plan.items.iter().map(|i| i.output.clone()).collect();
    assert_eq!(targets.len(), 5);
    assert!(targets.contains(&fs::canonicalize(&nested)?.join("시즌1/01.ass")));
    assert!(targets.contains(&fs::canonicalize(&nested)?.join("시즌2/01.ass")));
    assert!(targets.contains(&fs::canonicalize(&nested)?.join("clip.mp4.ass")));
    let again = scan(&input, &nested, Format::Ass, &cancel)?;
    assert_eq!(
        serde_json::to_string(&plan)?,
        serde_json::to_string(&again)?
    );
    let other = scan(&input, &output, Format::Srt, &cancel)?;
    assert_eq!(other.items.len(), 6);
    assert!(scan(&input, &input, Format::Ass, &cancel).is_err());
    assert!(scan(&input, &output, Format::Ass, &AtomicBool::new(true)).is_err());
    Ok(())
}
#[test]
fn stop_during_ocr_finishes_and_saves_current_video_only() -> anyhow::Result<()> {
    let (_temp, input, output) = tree()?;
    source(&input.join("01.mp4"))?;
    fs::create_dir(input.join("次"))?;
    fs::copy(input.join("01.mp4"), input.join("次/02.mp4"))?;
    let hard = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let calls = Rc::new(Cell::new(0));
    let loads = Cell::new(0);
    let req = request(scan(&input, &output, Format::Ass, &hard)?, true);
    let mut started = vec![];
    let report = run(
        &req,
        &hard,
        &stop,
        || {
            loads.set(loads.get() + 1);
            Ok(mock(calls.clone(), stop.clone(), hard.clone(), true, false))
        },
        |event| match event {
            Event::Started(i) => started.push(i),
            Event::Finished {
                index,
                outcome: Outcome::Saved { .. },
            } => assert!(req.plan.items[index].output.exists()),
            _ => {}
        },
    )?;
    assert_eq!(started, vec![0]);
    assert_eq!(loads.get(), 1);
    assert_eq!(calls.get(), 3);
    assert!(report.stopped);
    assert!(!report.cancelled);
    assert_eq!(report.saved(), 1);
    assert!(matches!(report.outcomes[1], Outcome::Pending));
    let ass = fs::read_to_string(&req.plan.items[0].output)?;
    assert!(ass.contains("0:00:00.00,0:00:01.50"));
    assert!(!req.plan.items[1].output.exists());
    assert!(fs::read_dir(&output)?.all(|f| !f
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".ocr-part-")));
    Ok(())
}
#[test]
fn queue_reuses_one_model_skips_outputs_and_continues_bad_video() -> anyhow::Result<()> {
    let (_temp, input, output) = tree()?;
    source(&input.join("01.mp4"))?;
    fs::copy(input.join("01.mp4"), input.join("03.mp4"))?;
    fs::copy(input.join("01.mp4"), input.join("04.mp4"))?;
    fs::write(input.join("02.mkv"), b"not a video")?;
    fs::write(output.join("04.srt"), "KEEP EXISTING")?;
    let hard = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let calls = Rc::new(Cell::new(0));
    let loads = Cell::new(0);
    let req = request(scan(&input, &output, Format::Srt, &hard)?, true);
    let report = run(
        &req,
        &hard,
        &stop,
        || {
            loads.set(loads.get() + 1);
            Ok(mock(
                calls.clone(),
                stop.clone(),
                hard.clone(),
                false,
                false,
            ))
        },
        |_| {},
    )?;
    assert_eq!(loads.get(), 1);
    assert_eq!(report.saved(), 2);
    assert_eq!(report.failed(), 1);
    assert_eq!(report.skipped(), 1);
    assert!(!report.stopped);
    assert_eq!(fs::read_to_string(output.join("04.srt"))?, "KEEP EXISTING");
    assert!(output.join("01.srt").exists() && output.join("03.srt").exists());
    let again = run(
        &req,
        &hard,
        &stop,
        || anyhow::bail!("no healthy video should reload"),
        |_| {},
    )?;
    assert_eq!(again.skipped(), 3);
    assert_eq!(again.failed(), 1);
    Ok(())
}
#[test]
fn stop_before_start_does_not_decode_or_load_model() -> anyhow::Result<()> {
    let (_temp, input, output) = tree()?;
    fs::write(input.join("01.mp4"), b"invalid")?;
    let hard = AtomicBool::new(false);
    let req = request(scan(&input, &output, Format::Ass, &hard)?, true);
    let report = run(
        &req,
        &hard,
        &AtomicBool::new(true),
        || panic!("must not load"),
        |e| assert!(!matches!(e, Event::Started(_))),
    )?;
    assert!(report.stopped);
    assert!(matches!(report.outcomes[0], Outcome::Pending));
    assert!(!output.join("01.ass").exists());
    Ok(())
}
#[test]
fn stop_during_save_publishes_current_file_and_nothing_after() -> anyhow::Result<()> {
    let (_temp, input, output) = tree()?;
    source(&input.join("01.mp4"))?;
    fs::copy(input.join("01.mp4"), input.join("02.mp4"))?;
    let hard = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let calls = Rc::new(Cell::new(0));
    let req = request(scan(&input, &output, Format::Json, &hard)?, true);
    let report = run(
        &req,
        &hard,
        &stop,
        || {
            Ok(mock(
                calls.clone(),
                stop.clone(),
                hard.clone(),
                false,
                false,
            ))
        },
        |e| {
            if matches!(
                e,
                Event::Progress {
                    phase: Phase::Saving,
                    ..
                }
            ) {
                stop.store(true, Ordering::Relaxed);
            }
        },
    )?;
    assert_eq!(report.saved(), 1);
    assert!(load_results(&output.join("01.json"))?.len() == 1);
    assert!(!output.join("02.json").exists());
    Ok(())
}
#[test]
fn overwrite_and_failed_worker_recovery_never_leave_partial_outputs() -> anyhow::Result<()> {
    let (_temp, input, output) = tree()?;
    source(&input.join("01.mp4"))?;
    fs::copy(input.join("01.mp4"), input.join("02.mp4"))?;
    let hard = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let calls = Rc::new(Cell::new(0));
    let loads = Cell::new(0);
    let req = request(scan(&input, &output, Format::Txt, &hard)?, false);
    fs::write(output.join("02.txt"), "OLD")?;
    let report = run(
        &req,
        &hard,
        &stop,
        || {
            loads.set(loads.get() + 1);
            Ok(mock(
                calls.clone(),
                stop.clone(),
                hard.clone(),
                false,
                loads.get() == 1,
            ))
        },
        |_| {},
    )?;
    assert_eq!(loads.get(), 2);
    assert_eq!(report.failed(), 1);
    assert_eq!(report.saved(), 1);
    assert!(!output.join("01.txt").exists());
    assert_eq!(
        fs::read_to_string(output.join("02.txt"))?,
        "今日は楽しかった！"
    );
    assert_eq!(fs::read_dir(&output)?.count(), 1);
    Ok(())
}
#[cfg(windows)]
#[test]
fn junctions_cannot_escape_input_or_output_roots() -> anyhow::Result<()> {
    let (temp, input, output) = tree()?;
    let outside = temp.path().join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("private.mp4"), b"fixture")?;
    let status = command("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(input.join("linked"))
        .arg(&outside)
        .output()?;
    assert!(status.status.success());
    fs::create_dir(input.join("nested"))?;
    source(&input.join("nested/01.mp4"))?;
    let status = command("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(output.join("nested"))
        .arg(&outside)
        .output()?;
    assert!(status.status.success());
    let hard = AtomicBool::new(false);
    let req = request(scan(&input, &output, Format::Ass, &hard)?, true);
    assert_eq!(req.plan.items.len(), 1);
    let report = run(
        &req,
        &hard,
        &AtomicBool::new(false),
        || panic!("output link must fail before inference"),
        |_| {},
    )?;
    assert_eq!(report.failed(), 1);
    assert!(!outside.join("01.ass").exists());
    Ok(())
}

#[test]
fn model_load_failure_stops_queue_and_keeps_unstarted_items_pending() -> anyhow::Result<()> {
    let (_temp, input, output) = tree()?;
    source(&input.join("01.mp4"))?;
    fs::copy(input.join("01.mp4"), input.join("02.mp4"))?;
    let hard = AtomicBool::new(false);
    let req = request(scan(&input, &output, Format::Ass, &hard)?, true);
    let loads = Cell::new(0);
    let report = run(
        &req,
        &hard,
        &AtomicBool::new(false),
        || {
            loads.set(loads.get() + 1);
            anyhow::bail!("model not installed")
        },
        |_| {},
    )?;
    assert_eq!(loads.get(), 1);
    assert!(report.fatal_error.is_some());
    assert_eq!(report.failed(), 1);
    assert!(matches!(report.outcomes[1], Outcome::Pending));
    assert_eq!(fs::read_dir(&output)?.count(), 0);
    Ok(())
}
#[test]
fn request_stop_on_last_video_reports_completion() -> anyhow::Result<()> {
    let (_temp, input, output) = tree()?;
    source(&input.join("01.mp4"))?;
    let hard = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let calls = Rc::new(Cell::new(0));
    let req = request(scan(&input, &output, Format::Ass, &hard)?, true);
    let report = run(
        &req,
        &hard,
        &stop,
        || Ok(mock(calls.clone(), stop.clone(), hard.clone(), true, false)),
        |_| {},
    )?;
    assert!(!report.stopped);
    assert_eq!(report.saved(), 1);
    Ok(())
}
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_read_does_not_hide_the_others() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, input, output) = tree()?;
    let locked = input.join("System Volume Information");
    std::fs::create_dir_all(&locked)?;
    std::fs::create_dir_all(input.join("z"))?;
    std::fs::write(input.join("a.mp4"), b"")?;
    std::fs::write(input.join("z/b.mp4"), b"")?;
    let allow =
        |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    allow(&locked, 0)?;
    let c = AtomicBool::new(false);
    let plan = scan(&input, &output, Format::Ass, &c);
    allow(&locked, 0o755)?;
    let plan = plan?;
    let names: Vec<_> = plan
        .items
        .iter()
        .map(|i| i.input.file_name().unwrap())
        .collect();
    assert_eq!(names, ["a.mp4", "b.mp4"]);
    assert_eq!(plan.unreadable, [std::fs::canonicalize(&locked)?]);
    assert!(plan.notice().contains("영상 2개"));
    assert!(plan.notice().contains("System Volume Information"));
    // The chosen folder itself still has to be readable.
    allow(&input, 0)?;
    let refused = scan(&input, &output, Format::Ass, &c);
    allow(&input, 0o755)?;
    assert!(refused.is_err());
    let plan = scan(&input, &output, Format::Ass, &c)?;
    assert!(plan.unreadable.is_empty() && !plan.notice().contains("읽을 수 없"));
    Ok(())
}
#[test]
fn finished_videos_give_their_frames_back_unless_told_otherwise() -> anyhow::Result<()> {
    for drop_frames in [true, false] {
        let (_temp, input, output) = tree()?;
        source(&input.join("01.mp4"))?;
        let hard = Arc::new(AtomicBool::new(false));
        let mut req = request(scan(&input, &output, Format::Srt, &hard)?, false);
        req.settings.drop_frames = drop_frames;
        let video = probe(&req.plan.items[0].input, &req.settings, &hard)?;
        let frames = || -> anyhow::Result<bool> {
            let dir = format!("frames-{}-pts-v1", req.settings.fps);
            Ok(video_cache(&video)?.join(dir).exists())
        };
        let go = |fail| {
            let make = || {
                Ok(mock(
                    Default::default(),
                    Default::default(),
                    hard.clone(),
                    false,
                    fail,
                ))
            };
            run(&req, &hard, &AtomicBool::new(false), make, |_| {})
        };
        // A failed video keeps them for the next try.
        assert_eq!(go(true)?.saved(), 0);
        assert!(frames()?, "failed");
        assert_eq!(go(false)?.saved(), 1);
        assert_eq!(frames()?, !drop_frames, "saved");
        assert!(output.join("01.srt").exists());
    }
    Ok(())
}
