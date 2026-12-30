use japanese_subtitle_ocr::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
fn settings() -> Settings {
    Settings {
        worker: "tests/fake_worker.py".into(),
        ..Default::default()
    }
}
#[test]
fn worker_reuses_process_and_reports_errors() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let p = tmp.path().join("image.png");
    std::fs::write(&p, b"fixture")?;
    let c = AtomicBool::new(false);
    let mut worker = Worker::start(&settings(), &c)?;
    assert_eq!(worker.capabilities().max_concurrency, 1);
    assert_eq!(worker.recognize(&p, &c)?.text, "1");
    assert_eq!(worker.recognize(&p, &c)?.text, "2");
    let e = tmp.path().join("error.png");
    std::fs::write(&e, b"fixture")?;
    assert!(worker
        .recognize(&e, &c)
        .unwrap_err()
        .to_string()
        .contains("controlled model failure"));
    Ok(())
}
#[test]
fn several_pictures_are_read_in_one_request() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let picture = |name: &str| -> anyhow::Result<std::path::PathBuf> {
        let path = tmp.path().join(name).with_extension("png");
        std::fs::write(&path, b"fixture")?;
        Ok(path)
    };
    let (a, b, short) = (picture("a")?, picture("b")?, picture("short")?);
    let c = AtomicBool::new(false);
    assert_eq!(Worker::start(&settings(), &c)?.together(), 1);
    let several = Settings {
        model: "mock-together".into(),
        ..settings()
    };
    let mut worker = Worker::start(&several, &c)?;
    assert_eq!(worker.together(), 3);
    let read = worker.recognize_all(&[a.clone(), b.clone(), a], &c)?;
    let texts: Vec<_> = read.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(texts, ["1", "2", "3"]);
    assert!(read.iter().all(|r| r.model == "mock-together"));
    // Nobody could tell which picture was left out.
    let error = worker.recognize_all(&[short, b], &c).unwrap_err();
    assert!(error.to_string().contains("1 answers for 2 pictures"));
    Ok(())
}
#[test]
fn worker_exit_and_bad_id_are_detected() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let c = AtomicBool::new(false);
    for name in ["exit", "bad_id"] {
        let p = tmp.path().join(format!("{name}.png"));
        std::fs::write(&p, b"fixture")?;
        let mut w = Worker::start(&settings(), &c)?;
        assert!(w.recognize(&p, &c).is_err());
    }
    Ok(())
}
#[test]
fn cancellation_interrupts_inflight_worker() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let p = tmp.path().join("cancel.png");
    std::fs::write(&p, b"fixture")?;
    let c = Arc::new(AtomicBool::new(false));
    let mut w = Worker::start(&settings(), &c)?;
    let worker_pid = w.info["pid"].as_u64().unwrap();
    let flag = c.clone();
    let signal = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        flag.store(true, Ordering::Relaxed);
    });
    let now = std::time::Instant::now();
    assert!(w.recognize(&p, &c).is_err());
    assert!(now.elapsed() < std::time::Duration::from_secs(3));
    signal.join().unwrap();
    drop(w);
    #[cfg(windows)]
    {
        let output = command("tasklist")
            .args(["/FI", &format!("PID eq {worker_pid}"), "/FO", "CSV", "/NH"])
            .output()?;
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains(&format!("\"{worker_pid}\"")),
            "Python interpreter survived cancellation"
        );
    }
    #[cfg(not(windows))]
    let _ = worker_pid;
    Ok(())
}

#[test]
fn model_runtime_and_cache_identity_are_isolated() -> anyhow::Result<()> {
    let c = AtomicBool::new(false);
    let old: Settings = serde_json::from_str(r#"{"fps":2,"python":"custom-python.exe"}"#)?;
    assert_eq!(old.model, MODEL);
    assert_eq!(old.python_executable(), "custom-python.exe");
    let manga = settings();
    let w = Worker::start(&manga, &c)?;
    let manga_id = w.identity();
    drop(w);
    let paddle = Settings {
        model: PADDLE_MODEL.into(),
        vl_python: manga.python.clone(),
        ..manga.clone()
    };
    assert_ne!(paddle.worker_signature(), manga.worker_signature());
    let w = Worker::start(&paddle, &c)?;
    assert!(w.identity().contains(PADDLE_MODEL));
    assert_ne!(w.identity(), manga_id);
    let paddle_id = w.identity();
    drop(w);
    // The choice of letters changes what is read. Off, it leaves stored results alone.
    let json = serde_json::to_string(&paddle)?;
    assert!(!json.contains("detect_text") && !json.contains("outlined_only"));
    let [mut detecting, mut outlined] = [paddle.clone(), paddle.clone()];
    detecting.detect_text = true;
    outlined.outlined_only = true;
    for other in [detecting, outlined] {
        assert_ne!(other.worker_signature(), paddle.worker_signature());
        assert_ne!(Worker::start(&other, &c)?.identity(), paddle_id);
    }
    let changed = Settings {
        vl_max_pixels: 501760,
        ..paddle
    };
    let w = Worker::start(&changed, &c)?;
    assert_ne!(paddle_id, w.identity());
    Ok(())
}

#[test]
fn windows_utf8_bom_settings_preserve_selected_model() -> anyhow::Result<()> {
    let mut bytes = vec![0xef, 0xbb, 0xbf];
    bytes.extend_from_slice(br#"{"model":"PaddlePaddle/PaddleOCR-VL-1.6"}"#);
    let s = Settings::from_json_bytes(&bytes)?;
    assert_eq!(s.model, PADDLE_MODEL);
    assert_eq!(s.python_executable(), ".venv-vl/Scripts/python.exe");
    Ok(())
}
#[test]
fn every_model_is_known_to_the_worker_and_runs_in_its_own_environment() -> anyhow::Result<()> {
    let worker = include_str!("../worker/backends.py");
    for id in [MODEL, PADDLE_MODEL, PADDLE_MANGA_MODEL, HAYAI_MODEL] {
        assert!(worker.contains(&format!(" = \"{id}\"\n")), "{id}");
        assert_ne!(model_label(id), id);
    }
    let c = AtomicBool::new(false);
    let mut s = settings();
    let detects = |s: &Settings| {
        anyhow::Ok(Worker::start(s, &c)?.info["inference"]["detect"] == serde_json::json!(true))
    };
    s.detect_text = true;
    assert!(!detects(&s)?, "CPT decides by itself");
    s.vl_python = std::mem::replace(&mut s.python, "missing".into());
    for id in [HAYAI_MODEL, PADDLE_MANGA_MODEL] {
        s.model = id.into();
        assert!(detects(&s)?, "{id}");
    }
    s.detect_text = false;
    assert!(!detects(&s)?);
    Ok(())
}
#[test]
fn the_mark_of_a_failure_is_the_same_on_both_sides() {
    let worker = include_str!("../worker/detector.py");
    assert!(worker.contains(&format!("FAILED_TEXT = \"{FAILED_TEXT}\"")));
}
#[test]
fn only_a_failed_worker_has_to_be_loaded_again() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let c = AtomicBool::new(false);
    for (name, usable) in [
        ("fine", true),
        ("error", false),
        ("bad_id", false),
        ("exit", false),
    ] {
        let p = tmp.path().join(format!("{name}.png"));
        std::fs::write(&p, b"fixture")?;
        let mut w = Worker::start(&settings(), &c)?;
        let _ = w.recognize(&p, &c);
        assert_eq!(w.usable(), usable, "{name}");
    }
    Ok(())
}
/// Recognizes `image` and presses cancel while the worker is busy with it.
fn cancel_during(w: &mut Worker, image: &std::path::Path) {
    let c = Arc::new(AtomicBool::new(false));
    let flag = c.clone();
    let signal = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        flag.store(true, Ordering::Relaxed);
    });
    let now = std::time::Instant::now();
    assert!(w.recognize(image, &c).is_err());
    assert!(now.elapsed() < std::time::Duration::from_millis(500));
    signal.join().unwrap();
}
#[test]
fn cancelled_worker_is_reused_unless_it_is_stuck() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let image = |name: &str| -> anyhow::Result<std::path::PathBuf> {
        let p = tmp.path().join(format!("{name}.png"));
        std::fs::write(&p, b"fixture")?;
        Ok(p)
    };
    let c = AtomicBool::new(false);
    let mut w = Worker::start(&settings(), &c)?;
    let (slow, fine, stuck) = (image("slow")?, image("fine")?, image("cancel")?);
    for round in 0..2 {
        cancel_during(&mut w, &slow);
        assert!(w.usable());
        // The late answer to the cancelled image must not be taken for this one.
        assert_eq!(w.recognize(&fine, &c)?.text, (round * 2 + 2).to_string());
    }
    cancel_during(&mut w, &stuck);
    assert!(w.usable());
    cancel_during(&mut w, &fine);
    assert!(!w.usable(), "no answer to either image");
    Ok(())
}
