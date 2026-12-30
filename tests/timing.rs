//! Subtitles must begin and end with the picture that shows them, not with the one OCR read.
use image::{Rgba, RgbaImage};
use japanese_subtitle_ocr::{batch, *};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};

const RATE: f64 = 24.;
/// Text, first picture with it, first picture without it. The second takes the first one's place.
const CAPTIONS: [(&str, u32, u32); 3] = [("一番", 19, 50), ("二番", 50, 77), ("三番", 99, 130)];
static NEVER: AtomicBool = AtomicBool::new(false);

/// White strokes with a dark outline, different for every caption.
fn letters(number: u32) -> RgbaImage {
    let mut picture = RgbaImage::new(640, 360);
    for grow in [4, 0] {
        let color = if grow > 0 {
            [20, 60, 130, 255]
        } else {
            [250, 250, 250, 255]
        };
        for letter in 0..8 {
            for stroke in 0..3 {
                let left = 130 + letter * 48;
                let (x, y, w, h) = match (letter + stroke * 2 + number) % 4 {
                    0 => (left, 292 + stroke * 14, 34, 7),
                    1 => (left + stroke * 13, 290, 7, 40),
                    2 => (left + 4, 296 + stroke * 11, 24, 7),
                    _ => (left + 27 - stroke * 9, 294, 7, 32),
                };
                for y in y - grow..y + h + grow {
                    for x in x - grow..x + w + grow {
                        picture.put_pixel(x, y, Rgba(color));
                    }
                }
            }
        }
    }
    picture
}
/// A clip with moving pictures behind the captions, whose first picture comes `late`.
fn clip(folder: &Path, name: &str, late: f64) -> anyhow::Result<PathBuf> {
    let mut cmd = command("ffmpeg");
    cmd.args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=duration=6"])
        .args(["-itsoffset", &late.to_string(), "-f", "lavfi", "-i"])
        .arg("testsrc2=size=640x360:rate=24:duration=6");
    let mut graph = String::from("[1:v]hue=h=t*40[v0]");
    for (i, (_, first, after)) in CAPTIONS.iter().enumerate() {
        let picture = folder.join(format!("caption-{i}.png"));
        letters(i as u32).save(&picture)?;
        cmd.arg("-i").arg(picture);
        let (input, next) = (i + 2, i + 1);
        graph +=
            &format!(";[v{i}][{input}:v]overlay=enable='gte(n,{first})*lt(n,{after})'[v{next}]");
    }
    let path = folder.join(name);
    cmd.args(["-filter_complex", &graph, "-map", "0:a", "-map", "[v3]"])
        .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"])
        .arg(&path);
    capture(cmd, &NEVER, Duration::from_secs(60))?;
    Ok(path)
}
const BOTTOM: Region = Region {
    x: 0.,
    y: 0.75,
    w: 1.,
    h: 0.25,
};
const TRACKS: [RegionTrack; 1] = [RegionTrack {
    lane: SubtitleLane::Single,
    region: BOTTOM,
}];
/// Reads the captions above without a mistake.
struct Reader(Vec<image::DynamicImage>);
impl Reader {
    fn new() -> Self {
        let cut = |i| BOTTOM.crop(&letters(i).into()).unwrap();
        Self((0..3).map(cut).collect())
    }
}
impl OcrBackend for Reader {
    fn identity(&self) -> String {
        "reader".into()
    }
    fn capabilities(&self) -> Capabilities {
        unreachable!()
    }
    fn recognize(&mut self, picture: &Path, _: &AtomicBool) -> anyhow::Result<Recognition> {
        let picture = image::open(picture)?.to_rgb8();
        let shown = |caption: &image::DynamicImage| {
            let caption = caption.to_rgba8();
            let white = caption.enumerate_pixels().filter(|(_, _, p)| p[0] == 250);
            let (mut alike, mut all) = (0, 0);
            for (x, y, _) in white {
                all += 1;
                alike += picture.get_pixel(x, y).0.iter().all(|v| *v > 200) as u32;
            }
            alike * 10 > all * 9
        };
        let text = (0..3).find(|i| shown(&self.0[*i])).map(|i| CAPTIONS[i].0);
        Ok(Recognition {
            text: text.unwrap_or_default().into(),
            elapsed_ms: 1.,
            confidence: None,
            model: "mock".into(),
            revision: "v1".into(),
            device: "cpu".into(),
        })
    }
}
fn settings(fps: u32) -> Settings {
    Settings {
        fps,
        colors: false,
        ..Default::default()
    }
}
/// How far the times are off, in pictures: that of the worst one, and that of all on average.
fn off(rows: &[Segment], delay: f64) -> (f64, f64) {
    let texts: Vec<_> = rows.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(texts, ["一番", "二番", "三番"]);
    let times = rows
        .iter()
        .zip(CAPTIONS)
        .flat_map(|(row, (_, first, after))| [(row.start, first), (row.end, after)]);
    let off: Vec<_> = times
        .map(|(time, picture)| ((time - delay) * RATE - picture as f64).abs())
        .collect();
    let worst = off.iter().copied().fold(0., f64::max);
    (worst, off.iter().sum::<f64>() / off.len() as f64)
}
#[test]
fn times_follow_the_pictures_and_not_the_frames_that_were_read() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    for (name, late) in [("clip.mp4", 0.), ("late.mkv", 1.)] {
        let path = clip(temp.path(), name, late)?;
        for fps in [2, 3] {
            let s = settings(fps);
            let v = probe(&path, &s, &NEVER)?;
            assert!((v.delay - late).abs() < 0.05, "{}", v.delay);
            let read = |frames: &[Frame], s: &Settings| {
                extract_tracks(
                    &v,
                    frames,
                    &TRACKS,
                    s,
                    &mut Reader::new(),
                    &NEVER,
                    |_, _| {},
                )
            };
            // Without the small pictures the times are those of the frames.
            let frames = sample(&v, &s, &NEVER)?;
            let plain = read(&frames, &s)?;
            assert_eq!(plain.fitted, None);
            assert!(off(&plain.segments, v.delay).0 > 2., "nothing to correct");

            let same = sample_for(&v, &TRACKS, &s, &NEVER)?;
            let times = |f: &[Frame]| f.iter().map(|f| f.time).collect::<Vec<_>>();
            assert_eq!(times(&same), times(&frames));
            let fitted = read(&same, &s)?;
            assert_eq!(
                fitted.fitted,
                Some(Fitted { found: 6, of: 6 }),
                "{name} {fps}"
            );
            // In between the last picture without the letters and the first one with them.
            let worst = off(&fitted.segments, v.delay).0;
            assert!((0.4..0.6).contains(&worst), "{name} {fps}: {worst}");
            let rows = &fitted.segments;
            assert_eq!(rows[0].end, rows[1].start, "no gap and no overlap");

            let unwanted = Settings {
                fit_times: false,
                ..s.clone()
            };
            let left = read(&same, &unwanted)?;
            assert_eq!(left.fitted, None);
            assert_eq!(off(&left.segments, v.delay), off(&plain.segments, v.delay));
        }
    }
    Ok(())
}
#[test]
fn small_pictures_are_made_once_per_area_and_go_with_the_frames() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let s = settings(2);
    let v = probe(&clip(temp.path(), "clip.mp4", 0.)?, &s, &NEVER)?;
    let folder = video_cache(&v)?.join("frames-2-pts-v1");
    let list = |kind: &str| -> Vec<PathBuf> {
        let files = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().path());
        let mut files: Vec<_> = files
            .filter(|p| p.extension().is_some_and(|e| e == kind))
            .collect();
        files.sort();
        files
    };
    let changed = |files: &[PathBuf]| -> Vec<_> {
        let times = files
            .iter()
            .map(|f| f.metadata().unwrap().modified().unwrap());
        times.collect()
    };
    sample(&v, &s, &NEVER)?;
    let frames = list("png");
    let (made, bytes) = (changed(&frames), fs::read(&frames[3])?);
    assert!(list("gray").is_empty(), "nobody asked for them");
    // The frames stay as they are when only the small pictures are missing.
    sample_for(&v, &TRACKS, &s, &NEVER)?;
    let first = list("gray");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].metadata()?.len() % 144, 0, "144 pictures");
    assert_eq!(changed(&frames), made);
    let since = changed(&first);
    sample_for(&v, &TRACKS, &s, &NEVER)?;
    assert_eq!(changed(&first), since, "made once");
    // One that was cut short does not count.
    let whole = fs::read(&first[0])?;
    fs::write(&first[0], &whole[..whole.len() / 2])?;
    sample_for(&v, &TRACKS, &s, &NEVER)?;
    assert!(fs::read(&first[0])? == whole);
    // Two areas have two sets, made in one go together with the frames.
    assert!(delete_frames(&v)? > whole.len() as u64);
    assert!(!folder.exists());
    sample_for(&v, &RegionTrack::split(), &s, &NEVER)?;
    assert_eq!((list("gray").len(), list("png").len()), (2, frames.len()));
    assert!(fs::read(&frames[3])? == bytes, "OCR sees the same");
    // An area that is none is refused like before.
    let nowhere = [RegionTrack {
        region: Region { w: 0., ..BOTTOM },
        ..TRACKS[0]
    }];
    let error = sample_for(&v, &nowhere, &s, &NEVER).err().unwrap();
    assert!(error.to_string().contains("Invalid subtitle region"));
    delete_frames(&v)?;
    Ok(())
}
#[test]
fn a_folder_of_videos_gets_exact_times_too() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (input, output) = (temp.path().join("in"), temp.path().join("out"));
    fs::create_dir_all(&input)?;
    fs::create_dir_all(&output)?;
    // The second one is prepared while the first one is read.
    for name in ["1.mp4", "2.mp4"] {
        let made = clip(temp.path(), name, 0.)?;
        fs::rename(made, input.join(name))?;
    }
    let request = batch::Request {
        plan: batch::scan(&input, &output, batch::Format::Json, &NEVER)?,
        settings: settings(2),
        tracks: TRACKS.to_vec(),
        skip_existing: false,
        translate: None,
    };
    let backend = || Ok(Box::new(Reader::new()) as Box<dyn OcrBackend>);
    let report = batch::run(&request, &NEVER, &NEVER, backend, |_| {})?;
    assert_eq!(report.saved(), 2);
    for item in &report.plan.items {
        let worst = off(&load_results(&item.output)?, 0.).0;
        assert!((0.4..0.6).contains(&worst), "{worst}");
    }
    Ok(())
}
