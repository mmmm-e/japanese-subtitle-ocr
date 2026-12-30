use japanese_subtitle_ocr::{
    playback::{subtitle_text, PlaybackEvent, Player},
    *,
};
use std::{
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
fn wait_frame(player: &Player, min: f64) -> f64 {
    let limit = Instant::now();
    loop {
        let (frame, events) = player.poll();
        for e in events {
            if let PlaybackEvent::Error(s) = e {
                panic!("{s}");
            }
        }
        if let Some(f) = frame {
            if f.time >= min {
                return f.time;
            }
        }
        assert!(
            limit.elapsed() < Duration::from_secs(15),
            "Playback frame timed out"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn playback_pause_resume_seek_and_end() -> anyhow::Result<()> {
    let settings = Settings::default();
    let video = probe(
        std::path::Path::new("fixtures/일본어 test.mp4"),
        &settings,
        &AtomicBool::new(false),
    )?;
    let mut player = Player::new();
    player.load(video.clone(), settings.clone(), 0., true, 0.);
    assert_eq!(wait_frame(&player, 0.), 0.);
    std::thread::sleep(Duration::from_millis(120));
    assert!(player.poll().0.is_none(), "Paused player advanced");
    player.pause(false);
    assert!(wait_frame(&player, 0.15) >= 0.15);
    player.pause(true);
    std::thread::sleep(Duration::from_millis(50));
    let _ = player.poll();
    std::thread::sleep(Duration::from_millis(100));
    assert!(player.poll().0.is_none());
    player.load(video.clone(), settings.clone(), 1.2, true, 0.);
    let t = wait_frame(&player, 1.2);
    assert!((t - 1.2).abs() < 0.04);
    player.load(video.clone(), settings.clone(), 0.4, true, 0.);
    let t = wait_frame(&player, 0.4);
    assert!((t - 0.4).abs() < 0.04, "Stale seek frame displayed");
    player.load(video, settings, 2.8, false, 0.);
    let start = Instant::now();
    loop {
        let (_, events) = player.poll();
        if events.iter().any(|e| matches!(e, PlaybackEvent::Ended)) {
            break;
        }
        assert!(!events.iter().any(|e| matches!(e, PlaybackEvent::Error(_))));
        assert!(start.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(10));
    }
    player.stop();
    Ok(())
}
#[test]
fn sound_can_be_used_again_after_a_player_is_gone() -> anyhow::Result<()> {
    let settings = Settings::default();
    let video = probe(
        std::path::Path::new("fixtures/재생 audio test.mp4"),
        &settings,
        &AtomicBool::new(false),
    )?;
    // Without a sound device it plays silently, which is fine here too.
    for _ in 0..4 {
        let mut player = Player::new();
        player.load(video.clone(), settings.clone(), 0., true, 0.);
        wait_frame(&player, 0.);
    }
    Ok(())
}
#[test]
fn broken_decoder_reports_error() -> anyhow::Result<()> {
    let mut player = Player::new();
    let s = Settings {
        ffmpeg: "no-such-ffmpeg-executable".into(),
        ..Default::default()
    };
    let v = Video {
        path: "missing.mp4".into(),
        duration: 1.,
        width: 320,
        height: 180,
        delay: 0.,
    };
    player.load(v, s, 0., false, 0.);
    let start = Instant::now();
    loop {
        if player
            .poll()
            .1
            .iter()
            .any(|e| matches!(e, PlaybackEvent::Error(_)))
        {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}
fn row(start: f64, end: f64, text: &str) -> Segment {
    Segment {
        lane: SubtitleLane::Single,
        start,
        end,
        text: text.into(),
        model: MODEL.into(),
        revision: "test".into(),
        review: true,
        frame: "frame.png".into(),
        crop: "crop.png".into(),
        elapsed_ms: 0.,
        confidence: None,
        observations: 1,
        variants: Vec::new(),
        merge_kind: None,
        edited: false,
        colors: None,
        accents: vec![],
        doubt: None,
        original: None,
    }
}
#[test]
fn subtitles_follow_boundaries_gaps_overlaps_and_edits() {
    let mut rows = vec![
        row(0., 1., "今日は"),
        row(1., 2., "また明日"),
        row(1.5, 2., "二行目"),
    ];
    assert_eq!(subtitle_text(&rows, -0.1), "");
    assert_eq!(subtitle_text(&rows, 0.999), "今日は");
    assert_eq!(subtitle_text(&rows, 1.), "また明日");
    assert_eq!(subtitle_text(&rows, 1.5), "また明日\n二行目");
    assert_eq!(subtitle_text(&rows, 2.), "");
    rows[1].text = "修正済み".into();
    assert_eq!(subtitle_text(&rows, 1.), "修正済み");
    rows[1].start = 1.2;
    assert_eq!(subtitle_text(&rows, 1.), "");
}

#[test]
fn saved_results_can_be_reopened_and_invalid_ranges_rejected() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("字幕.json");
    let rows = vec![row(0., 1., "保存済み")];
    export(&path, &rows)?;
    let loaded = load_results(&path)?;
    assert_eq!(subtitle_text(&loaded, 0.5), "保存済み");
    let mut invalid = loaded;
    invalid[0].end = -1.;
    std::fs::write(&path, serde_json::to_vec(&invalid)?)?;
    assert!(load_results(&path).is_err());
    Ok(())
}
#[test]
fn rotated_video_is_upright_and_identical_everywhere() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (flat, rotated) = (tmp.path().join("flat.mp4"), tmp.path().join("rotated.mp4"));
    let cancel = AtomicBool::new(false);
    let run = |build: &dyn Fn(&mut std::process::Command)| -> anyhow::Result<()> {
        let mut cmd = command("ffmpeg");
        cmd.args(["-v", "error"]);
        build(&mut cmd);
        capture(cmd, &cancel, Duration::from_secs(30)).map(|_| ())
    };
    // Left half red, right half blue; a quarter turn stacks them vertically.
    run(&|c| {
        c.args(["-f", "lavfi", "-i"])
            .arg("color=red:size=160x180:rate=10:duration=2[a];color=blue:size=160x180:rate=10:duration=2[b];[a][b]hstack")
            .args(["-c:v", "mpeg4", "-q:v", "2"])
            .arg(&flat);
    })?;
    run(&|c| {
        c.args(["-display_rotation", "90", "-i"])
            .arg(&flat)
            .args(["-c", "copy"])
            .arg(&rotated);
    })?;
    let s = Settings {
        fps: 1,
        ..Default::default()
    };
    let video = probe(&rotated, &s, &cancel)?;
    assert_eq!((video.width, video.height), (180, 320));
    let shown = preview(&video, 0., &s, &cancel)?.to_rgba8();
    let read = image::open(&sample(&video, &s, &cancel)?[0].path)?.to_rgba8();
    let mut player = Player::new();
    player.load(video, s, 0., true, 0.);
    let limit = Instant::now();
    let played = loop {
        if let (Some(frame), _) = player.poll() {
            break frame.image;
        }
        assert!(limit.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(10));
    };
    for image in [&shown, &read, &played] {
        assert_eq!(image.dimensions(), (180, 320));
        // Same half must be red in the picture the user marks and the one OCR reads.
        assert_eq!(
            image.get_pixel(90, 60)[0] > 128,
            shown.get_pixel(90, 60)[0] > 128
        );
        assert_ne!(
            image.get_pixel(90, 60)[0] > 128,
            image.get_pixel(90, 260)[0] > 128
        );
    }
    Ok(())
}
/// TS is the format where FFmpeg restarts the clock at the first picture.
#[test]
fn late_pictures_play_at_their_own_time() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("late.ts");
    let c = AtomicBool::new(false);
    let mut cmd = command("ffmpeg");
    cmd.args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=4"])
        .args(["-itsoffset", "1", "-f", "lavfi", "-i"])
        .arg("testsrc=size=160x90:rate=10:duration=3")
        .args(["-map", "0:a", "-map", "1:v", "-c:v", "libx264", "-g", "5"])
        .args(["-pix_fmt", "yuv420p", "-c:a", "aac"])
        .arg(&path);
    capture(cmd, &c, Duration::from_secs(30))?;
    let s = Settings {
        fps: 5,
        ..Default::default()
    };
    let v = probe(&path, &s, &c)?;
    // Decoded from the beginning; seeking in TS is only as precise as its key frames.
    let pictures: Vec<_> = sample(&v, &s, &c)?
        .iter()
        .map(|f| Ok((f.time, image::open(&f.path)?.to_rgba8())))
        .collect::<anyhow::Result<_>>()?;
    for start in [0., 0.5] {
        let mut player = Player::new();
        player.load(v.clone(), s.clone(), start, false, 0.);
        let limit = Instant::now();
        let shown = loop {
            if let Some(f) = player.poll().0.filter(|f| f.time >= 1.8) {
                break f;
            }
            assert!(limit.elapsed() < Duration::from_secs(15));
            std::thread::sleep(Duration::from_millis(5));
        };
        let (time, _) = pictures
            .iter()
            .min_by_key(|(_, picture)| {
                let pairs = picture.iter().zip(shown.image.iter());
                pairs.map(|(a, b)| a.abs_diff(*b) as u64).sum::<u64>()
            })
            .unwrap();
        assert!(
            (time - shown.time).abs() < 0.25,
            "started at {start}: picture of {time} shown at {}",
            shown.time
        );
    }
    Ok(())
}
#[test]
fn places_after_the_last_picture_show_it_and_end() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let settings = Settings::default();
    let c = AtomicBool::new(false);
    // Red, then blue for the last second. The sound goes on for 3 seconds more.
    let path = dir.path().join("tail.mp4");
    let done = std::process::Command::new(&settings.ffmpeg)
        .args(["-v", "error", "-y"])
        .args(["-f", "lavfi", "-i", "color=red:s=64x48:r=24:d=1"])
        .args(["-f", "lavfi", "-i", "color=blue:s=64x48:r=24:d=1"])
        .args(["-f", "lavfi", "-i", "sine=r=48000:d=5"])
        .args(["-filter_complex", "[0][1]concat=n=2[v]"])
        .args(["-map", "[v]", "-map", "2:a", "-pix_fmt", "yuv420p"])
        .arg(&path)
        .status()?;
    assert!(done.success());
    let video = probe(&path, &settings, &c)?;
    let blue = |p: image::Rgba<u8>| p[2] > 150 && p[0] < 90;
    let mut player = Player::new();
    for back in [0.001, 1., 2.9] {
        let at = video.duration - back;
        let still = preview(&video, at, &settings, &c)?.to_rgba8();
        assert!(blue(*still.get_pixel(30, 20)), "{back} s before the end");
        for paused in [true, false] {
            player.load(video.clone(), settings.clone(), at, paused, 0.);
            let start = Instant::now();
            let (mut shown, mut ended) = (false, false);
            while !ended {
                let (frame, events) = player.poll();
                shown |= frame.is_some_and(|f| blue(*f.image.get_pixel(30, 20)));
                for e in events {
                    match e {
                        PlaybackEvent::Error(e) => panic!("{back} s before the end: {e}"),
                        PlaybackEvent::Ended => ended = true,
                        _ => {}
                    }
                }
                assert!(start.elapsed() < Duration::from_secs(15));
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(shown, "{back} s before the end: the last picture");
        }
    }
    // A picture that exists is still found directly.
    let still = preview(&video, 0.5, &settings, &c)?.to_rgba8();
    assert!(still.get_pixel(30, 20)[0] > 150);
    Ok(())
}
