//! Reading while the video is still being taken apart, several pictures at once, and without
//! those between two that show the same subtitle.
use japanese_subtitle_ocr::*;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

static NEVER: AtomicBool = AtomicBool::new(false);
const TRACK: [RegionTrack; 1] = [RegionTrack {
    lane: SubtitleLane::Single,
    region: Region {
        x: 0.,
        y: 0.5,
        w: 1.,
        h: 0.5,
    },
}];
/// What is written, as the colour of a box, from when to when.
const SHOWN: [(&str, &str, f64, f64); 6] = [
    ("赤", "red", 1., 4.),
    ("青", "blue", 4., 6.2),
    // Shorter than the pictures are apart that are read first.
    ("緑", "lime", 6.2, 6.7),
    ("青", "blue", 7.9, 8.4),
    ("赤", "red", 9., 10.1),
    // The same again after a moment without any.
    ("赤", "red", 10.6, 11.5),
];
/// Boxes in front of something that never stands still.
fn clip(path: &Path, size: &str, seconds: u32) -> anyhow::Result<()> {
    let mut graph = format!("testsrc=size={size}:rate=30:duration={seconds},noise=alls=12:allf=t");
    for (_, color, from, to) in SHOWN {
        graph += &format!(
            ",drawbox=x=iw/4:y=ih*0.7:w=iw/2:h=ih/5:color={color}:t=fill\
             :enable='gte(t,{from})*lt(t,{to})'"
        );
    }
    let mut cmd = command("ffmpeg");
    cmd.args(["-v", "error", "-f", "lavfi", "-i", &graph])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-qp", "0"])
        .arg(path);
    capture(cmd, &NEVER, Duration::from_secs(60))?;
    Ok(())
}
/// Reads the boxes and remembers how it was asked.
#[derive(Default)]
struct Reader {
    together: usize,
    /// The pictures of each request.
    asked: Vec<Vec<PathBuf>>,
    /// Must not be there yet when the first picture is read.
    early: Option<PathBuf>,
    /// Is set while the first picture is read.
    cancel: Option<&'static AtomicBool>,
}
impl Reader {
    fn new(together: usize) -> Self {
        Self {
            together,
            ..Default::default()
        }
    }
    fn read(&self) -> usize {
        self.asked.iter().map(Vec::len).sum()
    }
}
impl OcrBackend for Reader {
    fn identity(&self) -> String {
        "boxes".into()
    }
    fn capabilities(&self) -> Capabilities {
        unreachable!()
    }
    fn together(&self) -> usize {
        self.together
    }
    fn recognize(&mut self, _: &Path, _: &AtomicBool) -> anyhow::Result<Recognition> {
        unreachable!("all pictures are read at once")
    }
    fn recognize_all(
        &mut self,
        pictures: &[PathBuf],
        _: &AtomicBool,
    ) -> anyhow::Result<Vec<Recognition>> {
        assert!((1..=self.together).contains(&pictures.len()));
        if let Some(late) = self.early.take() {
            assert!(!late.exists(), "FFmpeg was done before anything was read");
        }
        if let Some(cancel) = self.cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        self.asked.push(pictures.into());
        let read = |path: &PathBuf| {
            let picture = image::open(path)?.to_rgb8();
            let (w, h) = picture.dimensions();
            let mut seen = [0.3, 0.5, 0.7].map(|x| {
                let pixel = picture.get_pixel((w as f32 * x) as u32, h * 6 / 10).0;
                pixel.map(|v| v > 128)
            });
            seen.sort();
            let text = match (seen[0], seen[0] == seen[2]) {
                ([true, false, false], true) => "赤",
                ([false, false, true], true) => "青",
                ([false, true, false], true) => "緑",
                _ => "",
            };
            Ok(Recognition {
                text: text.into(),
                elapsed_ms: 1.,
                confidence: None,
                model: "mock".into(),
                revision: "v1".into(),
                device: "cpu".into(),
            })
        };
        pictures.iter().map(read).collect()
    }
}
fn settings(skip_same: bool) -> Settings {
    Settings {
        skip_same,
        ..Default::default()
    }
}
type Row = (String, f64, f64, u32);
fn rows(extraction: &Extraction) -> Vec<Row> {
    let row = |r: &Segment| (r.text.clone(), r.start, r.end, r.observations);
    extraction.segments.iter().map(row).collect()
}
fn forget(v: &Video) -> anyhow::Result<()> {
    for folder in ["ocr", "crops"] {
        fs::remove_dir_all(video_cache(v)?.join(folder))?;
    }
    Ok(())
}
#[test]
fn skipping_and_reading_at_once_change_nothing_but_the_work() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("video.mp4");
    clip(&path, "320x180", 12)?;
    let v = probe(&path, &settings(true), &NEVER)?;
    let frames = sample_for(&v, &TRACK, &settings(true), &NEVER)?;
    assert!(frames.len() > 30);
    let extract = |skip, reader: &mut Reader| {
        extract_tracks(
            &v,
            &frames,
            &TRACK,
            &settings(skip),
            reader,
            &NEVER,
            |_, _| {},
        )
    };
    let mut every = Reader::new(1);
    let expected = extract(false, &mut every)?;
    assert_eq!(every.read(), frames.len());
    let texts: Vec<_> = expected.segments.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(texts, SHOWN.map(|s| s.0));

    for together in [1, 4, 8] {
        forget(&v)?;
        let mut reader = Reader::new(together);
        let skipped = extract(true, &mut reader)?;
        assert_eq!(rows(&skipped), rows(&expected), "{together} at once");
        assert_eq!(skipped.fitted, expected.fitted);
        let colors = |e: &Extraction| e.segments.iter().map(|r| r.colors).collect::<Vec<_>>();
        assert_eq!(colors(&skipped), colors(&expected));
        let share = reader.read() as f32 / frames.len() as f32;
        assert!(share < 0.85, "{share} of the pictures read");
        let most = reader.asked.iter().map(Vec::len).max();
        assert_eq!(most, Some(together));
        // Only what was read is stored, and every subtitle has its picture.
        let stored = fs::read_dir(video_cache(&v)?.join("crops"))?.count();
        assert_eq!(stored, reader.read());
        assert!(skipped.segments.iter().all(|r| r.crop.is_file()));

        let mut again = Reader::new(together);
        assert_eq!(rows(&extract(true, &mut again)?), rows(&expected));
        assert_eq!(again.read(), 0, "all of it is stored");
        // Those left out are read once somebody wants every picture.
        assert_eq!(rows(&extract(false, &mut again)?), rows(&expected));
        assert_eq!(again.read() + reader.read(), frames.len());
    }
    Ok(())
}
#[test]
fn pictures_that_look_the_same_are_read_once() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let shades = [10u8, 200].map(|shade| -> anyhow::Result<PathBuf> {
        let path = temp.path().join(format!("{shade}.png"));
        image::RgbImage::from_pixel(32, 32, image::Rgb([shade; 3])).save(&path)?;
        Ok(path)
    });
    let shades = shades.into_iter().collect::<anyhow::Result<Vec<_>>>()?;
    let frames: Vec<_> = (0..20)
        .map(|i| Frame {
            time: i as f64 / 3.,
            path: shades[i % 2].clone(),
        })
        .collect();
    let path = temp.path().join("video.mp4");
    clip(&path, "64x64", 1)?;
    let s = Settings {
        fit_times: false,
        ..settings(true)
    };
    let v = probe(&path, &s, &NEVER)?;
    let mut reader = Reader::new(8);
    // Nothing is written on them.
    extract_tracks(&v, &frames, &TRACK, &s, &mut reader, &NEVER, |_, _| {})?;
    assert_eq!(reader.read(), 2);
    Ok(())
}
#[test]
fn the_model_reads_while_the_video_is_still_taken_apart() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("video.mp4");
    clip(&path, "960x540", 12)?;
    let s = settings(true);
    let v = probe(&path, &s, &NEVER)?;
    let folder = video_cache(&v)?.join("frames-3-pts-v1");
    let manifest = folder.join("manifest.json");
    // Left behind by a run that was cancelled. None of it may be taken for a new picture.
    fs::create_dir_all(&folder)?;
    for i in 1..100 {
        fs::write(folder.join(format!("{i:08}.png")), "old")?;
    }
    let mut reader = Reader::new(4);
    reader.early = Some(manifest.clone());
    let mut shares = vec![0.];
    let read = while_sampling(&v, &TRACK, &s, |feed| {
        extract_feed(&v, feed, &TRACK, &s, &mut reader, &NEVER, |p, _| {
            shares.push(p)
        })
    })?;
    assert!(reader.early.is_none() && manifest.exists());
    assert!(shares.is_sorted() && shares.last() == Some(&1.));
    assert_eq!(fs::read(folder.join("00000099.png")).ok(), None);

    // The same as one after the other.
    fs::remove_dir_all(&folder)?;
    forget(&v)?;
    let frames = sample_for(&v, &TRACK, &s, &NEVER)?;
    let mut reader = Reader::new(4);
    let slow = extract_tracks(&v, &frames, &TRACK, &s, &mut reader, &NEVER, |_, _| {})?;
    assert_eq!(rows(&read), rows(&slow));
    assert_eq!(read.fitted, slow.fitted);
    assert!(read.fitted.is_some_and(|f| f.found > 0));
    // Stored frames are handed on as well.
    let mut again = Reader::new(4);
    let stored = while_sampling(&v, &TRACK, &s, |feed| {
        extract_feed(&v, feed, &TRACK, &s, &mut again, &NEVER, |_, _| {})
    })?;
    assert_eq!((rows(&stored), again.read()), (rows(&slow), 0));
    Ok(())
}
#[test]
fn a_failure_on_either_side_ends_both() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("video.mp4");
    clip(&path, "960x540", 12)?;
    let s = settings(true);
    let v = probe(&path, &s, &NEVER)?;
    let manifest = video_cache(&v)?.join("frames-3-pts-v1/manifest.json");
    // The model cannot be loaded.
    let failed = while_sampling(&v, &TRACK, &s, |_| -> anyhow::Result<()> {
        anyhow::bail!("no model")
    });
    assert_eq!(failed.unwrap_err().to_string(), "no model");
    assert!(!manifest.exists(), "FFmpeg went on to the end");
    // The user cancels.
    static CANCEL: AtomicBool = AtomicBool::new(false);
    let extract = |s: &Settings, cancel: &AtomicBool, reader: &mut Reader| {
        while_sampling(&v, &TRACK, s, |feed| {
            extract_feed(&v, feed, &TRACK, s, reader, cancel, |_, _| {})
        })
    };
    let mut reader = Reader::new(1);
    reader.cancel = Some(&CANCEL);
    let error = extract(&s, &CANCEL, &mut reader).err().unwrap();
    assert_eq!(
        (error.to_string().as_str(), reader.read()),
        ("Cancelled", 1)
    );
    assert!(!manifest.exists());
    // FFmpeg cannot be started.
    let missing = Settings {
        ffmpeg: "no-such-program".into(),
        ..s.clone()
    };
    let mut reader = Reader::new(1);
    assert!(extract(&missing, &NEVER, &mut reader).is_err());
    assert_eq!(reader.read(), 0);
    Ok(())
}
#[test]
fn skipping_is_a_setting_that_keeps_ocr_results() -> anyhow::Result<()> {
    let (usual, off) = (settings(true), settings(false));
    assert!(Settings::default().skip_same && Settings::from_json_bytes(b"{}")?.skip_same);
    assert_eq!(usual.ocr_cache_settings(), off.ocr_cache_settings());
    assert_eq!(usual.worker_signature(), off.worker_signature());
    // Results of earlier versions have the settings in their names.
    assert!(!serde_json::to_string(&usual)?.contains("skip_same"));
    assert!(!Settings::from_json_bytes(&serde_json::to_vec(&off)?)?.skip_same);
    Ok(())
}
