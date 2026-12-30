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
#[path = "common/ai.rs"]
mod fake;
use fake::{ok, translator, Fake};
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
        translate: None,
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
    // The first and the last of three pictures; they say the same.
    assert_eq!(calls.get(), 2);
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
/// Two videos, and an AI at the address of the fake server.
fn to_translate(
    input: &Path,
    output: &Path,
    provider: ai::Provider,
    fake: &Fake,
) -> anyhow::Result<Request> {
    source(&input.join("01.mp4"))?;
    // Its own name looks like the translation of the first.
    fs::copy(input.join("01.mp4"), input.join("01.ko.mp4"))?;
    let mut config = ai::Config {
        provider,
        ..Default::default()
    };
    config.choice_mut().model = "m".into();
    let client = ai::Client::new(&config, Some("k".into()))?;
    let plan = scan(input, output, Format::Srt, &AtomicBool::new(false))?;
    Ok(Request {
        translate: Some(Arc::new(client.at(&fake.url))),
        ..request(plan, true)
    })
}
fn translations(report: &Report) -> Vec<Option<Translation>> {
    let all = report.outcomes.iter();
    all.map(|o| o.translation().cloned()).collect()
}
#[test]
fn each_video_is_translated_into_a_file_of_its_own() -> anyhow::Result<()> {
    for provider in [ai::Provider::Gemini, ai::Provider::Local] {
        let (_temp, input, output) = tree()?;
        let fake = translator();
        let req = to_translate(&input, &output, provider, &fake)?;
        let (hard, stop) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let calls = Rc::new(Cell::new(0));
        let mut order = vec![];
        let go = |order: &mut Vec<(usize, bool)>| {
            run(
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
                |event| {
                    if let Event::Progress { index, phase, .. } = event {
                        let step = (index, phase == Phase::Translating);
                        if order.last() != Some(&step) {
                            order.push(step);
                        }
                    }
                },
            )
        };
        let report = go(&mut order)?;
        assert_eq!(report.translations(), (2, 0, 0), "{:?}", report.outcomes);
        // At home the two models take turns, so all videos are read first.
        let expected = match provider {
            ai::Provider::Local => [(0, false), (1, false), (0, true), (1, true)],
            _ => [(0, false), (0, true), (1, false), (1, true)],
        };
        assert_eq!(order, expected);
        let read = |name: &str| fs::read_to_string(output.join(name)).unwrap();
        for (original, translated) in [
            ("01.srt", "01.translated.ko.srt"),
            ("01.ko.srt", "01.ko.ko.srt"),
        ] {
            assert!(read(original).contains("今日は楽しかった！"));
            assert!(read(translated).contains("번역 "), "{}", read(translated));
            assert!(!read(translated).contains("今日"));
            let times = |text: String| text.lines().nth(1).unwrap().to_string();
            assert_eq!(times(read(original)), times(read(translated)));
        }
        // Everything is there now. A translation that is missing is made up for.
        let asked = fake.asked().len();
        let report = go(&mut vec![])?;
        assert_eq!((report.skipped(), fake.asked().len()), (2, asked));
        fs::remove_file(output.join("01.ko.ko.srt"))?;
        fs::write(output.join("01.ko.srt"), "직접 고친 원문")?;
        let report = go(&mut vec![])?;
        assert_eq!((report.skipped(), report.translations()), (1, (1, 0, 0)));
        assert!(read("01.ko.ko.srt").contains("번역 "));
        assert_eq!(read("01.ko.srt"), "직접 고친 원문");
    }
    Ok(())
}
#[test]
fn a_failed_translation_keeps_the_original_and_is_not_tried_for_every_video() -> anyhow::Result<()>
{
    let (_temp, input, output) = tree()?;
    let fake = Fake::new(|_, _| {
        let (_, extra, body) = ok(serde_json::json!({"error": {"message": "bad key"}}));
        (401, extra, body)
    });
    let req = to_translate(&input, &output, ai::Provider::OpenAi, &fake)?;
    let (hard, stop) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let calls = Rc::new(Cell::new(0));
    let backend = || {
        Ok(mock(
            calls.clone(),
            stop.clone(),
            hard.clone(),
            false,
            false,
        ))
    };
    let report = run(&req, &hard, &stop, backend, |_| {})?;
    assert_eq!((report.saved(), report.translations()), (2, (0, 2, 0)));
    assert_eq!(fake.asked().len(), 1);
    assert!(output.join("01.srt").exists() && output.join("01.ko.srt").exists());
    assert_eq!(fs::read_dir(&output)?.count(), 2);
    let outcome = &report.outcomes[1];
    assert!(outcome.label().ends_with("번역 실패"));
    assert!(outcome.detail().unwrap().contains("API 키"));
    assert!(!serde_json::to_string(&report)?.contains("\"k\""));
    Ok(())
}
#[test]
fn stopping_leaves_the_translations_at_home_for_the_next_time() -> anyhow::Result<()> {
    let (_temp, input, output) = tree()?;
    let fake = translator();
    let req = to_translate(&input, &output, ai::Provider::Local, &fake)?;
    let (hard, stop) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let calls = Rc::new(Cell::new(0));
    let backend = || Ok(mock(calls.clone(), stop.clone(), hard.clone(), true, false));
    let report = run(&req, &hard, &stop, backend, |_| {})?;
    assert!(report.stopped);
    assert_eq!(translations(&report), [Some(Translation::Waiting), None]);
    assert!(report.outcomes[0].label().ends_with("번역 대기"));
    let translating = |a: &fake::Asked| a.line.contains("chat");
    assert!(!fake.asked().iter().any(translating));
    // The next run takes it from there.
    stop.store(false, Ordering::Relaxed);
    let backend = || {
        Ok(mock(
            calls.clone(),
            stop.clone(),
            hard.clone(),
            false,
            false,
        ))
    };
    let report = run(&req, &hard, &stop, backend, |_| {})?;
    assert_eq!(report.translations(), (2, 0, 0));
    Ok(())
}
#[test]
fn a_translation_that_is_cancelled_waits_for_the_next_time() -> anyhow::Result<()> {
    for provider in [ai::Provider::OpenAi, ai::Provider::Local] {
        let (_temp, input, output) = tree()?;
        let (hard, stop) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let cancel = hard.clone();
        let fake = Fake::new(move |_, _| {
            cancel.store(true, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(400));
            ok(serde_json::Value::Null)
        });
        let req = to_translate(&input, &output, provider, &fake)?;
        let calls = Rc::new(Cell::new(0));
        let backend = || {
            Ok(mock(
                calls.clone(),
                stop.clone(),
                hard.clone(),
                false,
                false,
            ))
        };
        let report = run(&req, &hard, &stop, backend, |_| {})?;
        assert!(report.cancelled);
        assert_eq!(translations(&report)[0], Some(Translation::Waiting));
        assert_eq!(report.translations().1, 0);
        assert!(output.join("01.ko.srt").exists() || output.join("01.srt").exists());
    }
    Ok(())
}
/// Waits while the first video is read until the frames of the second are there.
struct Watching {
    next: Video,
    stop: Arc<AtomicBool>,
    seen: Rc<Cell<bool>>,
}
impl Watching {
    fn frames(video: &Video) -> PathBuf {
        video_cache(video).unwrap().join("frames-2-pts-v1")
    }
}
impl OcrBackend for Watching {
    fn identity(&self) -> String {
        "watching-v1".into()
    }
    fn capabilities(&self) -> Capabilities {
        unreachable!()
    }
    fn recognize(&mut self, _: &Path, _: &AtomicBool) -> anyhow::Result<Recognition> {
        let ready = Self::frames(&self.next).join("manifest.json");
        for _ in 0..500 {
            self.seen.set(self.seen.get() || ready.exists());
            if self.seen.get() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.stop.store(true, Ordering::Relaxed);
        Ok(Recognition {
            text: "字幕".into(),
            elapsed_ms: 1.,
            confidence: None,
            model: "mock".into(),
            revision: "v1".into(),
            device: "cpu".into(),
        })
    }
}
#[test]
fn the_next_video_is_prepared_early_but_leaves_nothing_after_a_stop() -> anyhow::Result<()> {
    let (_temp, input, output) = tree()?;
    source(&input.join("01.mp4"))?;
    fs::copy(input.join("01.mp4"), input.join("02.mp4"))?;
    fs::copy(input.join("01.mp4"), input.join("03.mp4"))?;
    // There is nothing to do for the second one.
    fs::write(output.join("02.ass"), "")?;
    let hard = AtomicBool::new(false);
    let stop = Arc::new(AtomicBool::new(false));
    let req = request(scan(&input, &output, Format::Ass, &hard)?, true);
    let open = |i: usize| probe(&req.plan.items[i].input, &req.settings, &hard);
    let (skipped, next) = (open(1)?, open(2)?);
    let seen = Rc::new(Cell::new(false));
    let backend = || -> anyhow::Result<Box<dyn OcrBackend>> {
        Ok(Box::new(Watching {
            next: next.clone(),
            stop: stop.clone(),
            seen: seen.clone(),
        }))
    };
    let report = run(&req, &hard, &stop, backend, |_| {})?;
    assert!(seen.get() && report.stopped && report.saved() == 1);
    assert!(!Watching::frames(&next).exists());
    assert!(!Watching::frames(&skipped).exists());
    // Then it is read like any other.
    stop.store(false, Ordering::Relaxed);
    let report = run(&req, &hard, &stop, backend, |_| {})?;
    assert_eq!((report.saved(), report.skipped()), (1, 2));
    assert!(output.join("03.ass").exists());
    Ok(())
}
