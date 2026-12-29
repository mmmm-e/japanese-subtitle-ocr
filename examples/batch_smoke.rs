use japanese_subtitle_ocr::{batch::*, *};
use std::{
    cell::Cell,
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
fn main() -> anyhow::Result<()> {
    let input = Path::new(".cache/batch-smoke-input");
    let output = Path::new(".cache/batch-smoke-subtitles");
    for relative in ["시즌1/01.mp4", "시즌2/02.mp4"] {
        let p = input.join(relative);
        fs::create_dir_all(p.parent().unwrap())?;
        fs::copy("fixtures/일본어 test.mp4", p)?;
    }
    let hard = AtomicBool::new(false);
    let stop = AtomicBool::new(false);
    let loads = Cell::new(0);
    let request = Request {
        plan: scan(input, output, Format::Ass, &hard)?,
        settings: Settings {
            model: PADDLE_MODEL.into(),
            device: "cuda".into(),
            fps: 1,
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
        skip_existing: false,
        translate: None,
    };
    let report = run(
        &request,
        &hard,
        &stop,
        || {
            loads.set(loads.get() + 1);
            let worker = Worker::start(&request.settings, &hard)?;
            anyhow::ensure!(
                worker.info["device"]
                    .as_str()
                    .unwrap_or("")
                    .starts_with("cuda"),
                "not CUDA"
            );
            println!(
                "actual device={} GPU={}",
                worker.info["device"], worker.info["gpu"]
            );
            Ok(Box::new(worker))
        },
        |e| match e {
            Event::Started(i) => println!("video {} / 2", i + 1),
            Event::Progress {
                phase, fraction, ..
            } => println!("{} {:?}", phase.label(), fraction),
            _ => {}
        },
    )?;
    anyhow::ensure!(
        report.saved() == 2 && report.failed() == 0 && loads.get() == 1,
        "batch failed"
    );
    for item in &report.plan.items {
        anyhow::ensure!(
            fs::read_to_string(&item.output)?.contains("今日は楽しかった！"),
            "wrong subtitle"
        );
    }
    println!("PASS: two videos saved, model loaded once");
    let stopped = run(
        &request,
        &hard,
        &stop,
        || Ok(Box::new(Worker::start(&request.settings, &hard)?)),
        |e| {
            if matches!(
                e,
                Event::Progress {
                    phase: Phase::Recognizing,
                    ..
                }
            ) {
                stop.store(true, Ordering::Relaxed);
            }
        },
    )?;
    anyhow::ensure!(
        stopped.stopped && stopped.saved() == 1 && matches!(stopped.outcomes[1], Outcome::Pending),
        "graceful stop failed"
    );
    println!("PASS: stop request saved current video and left next pending");
    Ok(())
}
