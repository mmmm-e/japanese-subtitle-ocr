//! Extracts a video with real models on the CPU. Run it in the folder of an installed app.
use japanese_subtitle_ocr::*;
use std::{path::PathBuf, sync::atomic::AtomicBool};
fn main() -> anyhow::Result<()> {
    let path = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .expect("release_smoke <video>");
    let c = AtomicBool::new(false);
    for model in [HAYAI_MODEL, MODEL] {
        let s = Settings {
            model: model.into(),
            device: "cpu".into(),
            fps: 1,
            ..Default::default()
        };
        let v = probe(&path, &s, &c)?;
        let frames = sample(&v, &s, &c)?;
        let mut worker = Worker::start(&s, &c)?;
        let whole = Region {
            x: 0.,
            y: 0.,
            w: 1.,
            h: 1.,
        };
        let rows = pipeline(&v, &frames, whole, &s, &mut worker, &c, |_, _| {})?;
        for row in &rows {
            println!(
                "{}: {} -> {}: {}",
                model_label(model),
                row.start,
                row.end,
                row.text
            );
        }
        anyhow::ensure!(
            rows.iter().any(|r| r.text.contains("今日は楽しかった")),
            "{model}: the subtitle was not read"
        );
    }
    println!("PASS");
    Ok(())
}
