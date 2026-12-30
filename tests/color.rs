use image::RgbImage;
use japanese_subtitle_ocr::{color::*, doubt::*, history::select_same_colors, *};
use std::{collections::BTreeSet, io::Write, path::Path, process::Stdio, sync::atomic::AtomicBool};
const W: u32 = 1100;
const H: u32 = 260;
const WHITE: Rgb = [255; 3];
const TEAL: Rgb = [46, 168, 182];
const PINK: Rgb = [250, 110, 160];

/// What the fixture says. The first five characters end before x = 403.
const TEXT: &str = "今日は楽しかった！";
const YELLOW: Rgb = [255, 235, 0];
/// Distance of every pixel to the lettering of the fixture, up to 12.
fn lettering() -> anyhow::Result<Vec<f32>> {
    let text = image::open("fixtures/japanese.png")?.to_luma8();
    let mut ink = Vec::new();
    for (x, y, p) in text.enumerate_pixels().filter(|(_, _, p)| p.0[0] < 110) {
        ink.push((x as i32 + 50, y as i32 + 50, p.0[0]));
    }
    assert!(ink.len() > 1000);
    let mut out = vec![f32::MAX; (W * H) as usize];
    for (x, y, _) in ink {
        for dy in -12..=12i32 {
            for dx in -12..=12i32 {
                let (u, v) = (x + dx, y + dy);
                if u >= 0 && v >= 0 && u < W as i32 && v < H as i32 {
                    let d = &mut out[(v as u32 * W + u as u32) as usize];
                    *d = d.min(((dx * dx + dy * dy) as f32).sqrt());
                }
            }
        }
    }
    Ok(out)
}
/// Lettering thickened by 1.5 px, then outlines of the given widths, over a moving scene.
fn picture(letters: &[f32], fill: Rgb, outlines: &[(Rgb, f32)], time: u32) -> RgbImage {
    let tones = [
        [205, 165, 140],
        [238, 236, 230],
        [40, 42, 60],
        [95, 120, 75],
        [120, 135, 175],
    ];
    RgbImage::from_fn(W, H, |x, y| {
        let d = letters[(y * W + x) as usize];
        let mut edge = 1.5;
        if d <= edge {
            return image::Rgb(fill);
        }
        for (color, width) in outlines {
            edge += width;
            if d <= edge {
                return image::Rgb(*color);
            }
        }
        // Soft diagonal shapes with some grain.
        let at = (x + 14 * time) as f32 / 90. + (y as f32 / 60.).sin() * 1.5;
        let tone = tones[at as usize % tones.len()];
        let light = 0.85 + 0.15 * (at * 2.3).cos();
        let grain = (x * 7 + y * 13 + time * 5) % 9;
        image::Rgb(tone.map(|v| (v as f32 * light) as u8 + grain as u8))
    })
}
/// The same with the first five characters in yellow.
fn emphasised(letters: &[f32], outlines: &[(Rgb, f32)], time: u32) -> RgbImage {
    let mut p = picture(letters, WHITE, outlines, time);
    let loud = picture(letters, YELLOW, outlines, time);
    for x in 0..403 {
        (0..H).for_each(|y| p.put_pixel(x, y, *loud.get_pixel(x, y)));
    }
    p
}
fn near(a: Rgb, b: Rgb) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 28)
}
fn row(start: f64, end: f64) -> Segment {
    Segment {
        lane: SubtitleLane::Single,
        start,
        end,
        text: TEXT.into(),
        model: "mock".into(),
        revision: "1".into(),
        review: true,
        frame: "frame.png".into(),
        crop: "crop.png".into(),
        elapsed_ms: 1.,
        confidence: None,
        observations: 1,
        variants: vec![],
        merge_kind: None,
        edited: false,
        colors: None,
        accents: vec![],
        doubt: None,
        original: None,
    }
}
#[test]
fn letters_and_the_nearest_outline_are_told_apart() -> anyhow::Result<()> {
    let letters = lettering()?;
    let red = [225, 25, 45];
    type Case<'a> = (Rgb, &'a [(Rgb, f32)], Rgb);
    let cases: &[Case] = &[
        (WHITE, &[([0; 3], 4.)], [0; 3]),
        ([20, 20, 20], &[(WHITE, 4.)], WHITE),
        ([255, 230, 0], &[(red, 4.)], red),
        // A second outline in the colour of the letters must not turn them inside out.
        (WHITE, &[(TEAL, 5.), (WHITE, 3.)], TEAL),
        (WHITE, &[(PINK, 5.), (WHITE, 3.)], PINK),
        (red, &[(WHITE, 4.), (TEAL, 4.)], WHITE),
    ];
    for (fill, outlines, expected) in cases {
        for count in [1, 5] {
            let pictures: Vec<_> = (0..count)
                .map(|t| picture(&letters, *fill, outlines, t))
                .collect();
            let found = candidates(&pictures);
            let best = found.first().expect("lettering").colors;
            assert!(
                near(best.fill, *fill) && near(best.outline, *expected),
                "{fill:?} {outlines:?} from {count}: {best:?}"
            );
            // The characters of the fixture are about 63 px high with the added weight.
            let px = best.width.expect("width") as f32 / 1000. * 63.;
            assert!((px - outlines[0].1).abs() < 0.8, "{px} for {outlines:?}");
        }
    }
    Ok(())
}
#[test]
fn speakers_keep_their_style_and_unreadable_rows_stay_unset() -> anyhow::Result<()> {
    let letters = lettering()?;
    // Rows 0-3 teal, 4-5 pink; most of row 2 is yellow.
    let mut rows: Vec<_> = (0..8).map(|i| row(i as f64, i as f64 + 1.)).collect();
    let images = |r: &Segment| {
        let index = r.start as u32;
        let outline = if index < 4 { TEAL } else { PINK };
        let mut p = picture(&letters, WHITE, &[(outline, 5.), (WHITE, 3.)], index);
        match index {
            2 => p = emphasised(&letters, &[(outline, 5.), (WHITE, 3.)], index),
            // No lettering, and a picture without colour.
            6 => p = picture(&vec![f32::MAX; letters.len()], WHITE, &[], index),
            7 => p = image::DynamicImage::ImageRgb8(p).grayscale().to_rgb8(),
            _ => {}
        }
        vec![p]
    };
    colorize(&mut rows, images, &AtomicBool::new(false))?;
    let teal = rows[0].colors.unwrap();
    let pink = rows[4].colors.unwrap();
    assert_eq!((teal.fill, pink.fill), (WHITE, WHITE));
    assert!(near(teal.outline, TEAL) && near(pink.outline, PINK));
    assert!(
        rows[..4].iter().all(|r| r.colors == Some(teal)),
        "one exact style"
    );
    assert_eq!(rows[5].colors, Some(pink));
    let [loud] = &rows[2].accents[..] else {
        panic!("{:?}", rows[2].accents);
    };
    assert_eq!((&loud.text[..], loud.nth), ("今日は楽し", 0));
    assert!(near(loud.colors.fill, YELLOW) && loud.colors.outline == teal.outline);
    assert!(rows
        .iter()
        .filter(|r| r.start != 2.)
        .all(|r| r.accents.is_empty()));
    assert_eq!((rows[6].colors, rows[7].colors), (None, None));
    assert!(colorize(&mut rows, images, &AtomicBool::new(true)).is_err());
    let mut selected = BTreeSet::from([4]);
    select_same_colors(&rows, &mut selected);
    assert_eq!(selected, BTreeSet::from([4, 5]));
    Ok(())
}
#[test]
fn one_edit_changes_only_that_colour_in_the_selection() {
    let mut rows: Vec<_> = (0..4).map(|i| row(i as f64, i as f64 + 1.)).collect();
    let style = |fill, outline| {
        Some(TextColors {
            fill,
            outline,
            width: None,
        })
    };
    rows[0].colors = style(WHITE, TEAL);
    rows[1].colors = style(WHITE, PINK);
    repaint(
        &mut rows,
        &[0, 1, 2],
        style(WHITE, TEAL),
        style([9; 3], TEAL),
    );
    assert_eq!(rows[0].colors, style([9; 3], TEAL));
    assert_eq!(rows[1].colors, style([9; 3], PINK));
    assert_eq!(rows[2].colors, style([9; 3], [0; 3]));
    assert_eq!(rows[3].colors, None);
    repaint(&mut rows, &[0, 1], style([9; 3], TEAL), None);
    assert_eq!((rows[0].colors, rows[1].colors), (None, None));
}
struct Reader;
impl OcrBackend for Reader {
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
        "color-reader".into()
    }
    /// Tells the two subtitles apart by their colours; preprocessing may have removed the colours.
    fn recognize(&mut self, crop: &Path, _: &AtomicBool) -> anyhow::Result<Recognition> {
        let picture = image::open(crop)?.to_rgb8();
        let count = |c: Rgb| picture.pixels().filter(|p| near(p.0, c)).count();
        Ok(Recognition {
            text: if count(TEAL) > count(PINK) {
                "青"
            } else {
                TEXT
            }
            .into(),
            elapsed_ms: 1.,
            confidence: None,
            model: "mock".into(),
            revision: "1".into(),
            device: "cpu".into(),
        })
    }
}
#[test]
fn colours_travel_from_compressed_video_to_ass() -> anyhow::Result<()> {
    let letters = lettering()?;
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("video.mp4");
    let mut cmd = command("ffmpeg");
    cmd.args(["-v", "error", "-f", "rawvideo", "-pix_fmt", "rgb24"])
        .args(["-s", &format!("{W}x{H}"), "-r", "4", "-i", "-"])
        .args(["-c:v", "libx264", "-crf", "24", "-pix_fmt", "yuv420p"])
        .arg(&path)
        .stdin(Stdio::piped());
    let mut child = cmd.spawn()?;
    let mut pipe = child.stdin.take().unwrap();
    for t in 0..16 {
        let frame = if t < 8 {
            picture(&letters, WHITE, &[(TEAL, 5.), (WHITE, 3.)], t)
        } else {
            emphasised(&letters, &[(PINK, 5.), (WHITE, 3.)], t)
        };
        pipe.write_all(frame.as_raw())?;
    }
    drop(pipe);
    assert!(child.wait()?.success());
    let c = AtomicBool::new(false);
    let whole = [RegionTrack {
        lane: SubtitleLane::Single,
        region: Region {
            x: 0.,
            y: 0.,
            w: 1.,
            h: 1.,
        },
    }];
    let on = Settings {
        fps: 2,
        ..Default::default()
    };
    let v = probe(&path, &on, &c)?;
    let frames = sample(&v, &on, &c)?;
    let mut steps = Vec::new();
    let rows = pipeline_tracks(&v, &frames, &whole, &on, &mut Reader, &c, |p, _| {
        steps.push(p)
    })?;
    assert!(steps.windows(2).all(|p| p[0] <= p[1]) && steps.last() == Some(&1.));
    assert_eq!(rows.len(), 2);
    for (row, expected) in rows.iter().zip([TEAL, PINK]) {
        let colors = row.colors.expect("colours");
        assert_eq!(colors.fill, WHITE);
        assert!(near(colors.outline, expected), "{colors:?}");
    }
    let [r, g, b] = rows[0].colors.unwrap().outline;
    let ass = ass::render(&rows)?;
    // Outlines of 5 px around characters of 63 px, for characters of about 34 in the file.
    let borders = ass::Borders::new(&rows, &Default::default());
    let border = borders.of(&rows[0], None);
    assert!((2.1..3.1).contains(&border), "{border}");
    let tags = format!("\\1c&HFFFFFF&\\3c&H{b:02X}{g:02X}{r:02X}&\\bord{border}}}青");
    assert!(ass.contains(&tags), "{ass}");
    // The second subtitle switches to yellow and back in the middle of the line.
    let [loud] = &rows[1].accents[..] else {
        panic!("{:?}", rows[1].accents);
    };
    assert!(near(loud.colors.fill, YELLOW));
    let line = ass.lines().last().unwrap();
    let border = borders.of(&rows[1], None);
    assert!(
        line.contains(&format!("&\\bord{border}}}{{\\1c&H")),
        "{line}"
    );
    assert!(line.contains("}今日は楽し{\\1c&HFFFFFF&\\3c&H"), "{line}");
    assert!(line.ends_with("}かった！"), "{line}");
    let json = temp.path().join("rows.json");
    export(&json, &rows)?;
    let loaded = load_results(&json)?;
    assert_eq!(loaded[1].colors, rows[1].colors);
    assert_eq!(loaded[1].accents, rows[1].accents);
    // Rows from before this feature get the same answer from their stored pictures.
    let mut old = rows.clone();
    for r in &mut old {
        r.colors = None;
        r.accents.clear();
    }
    colorize(&mut old, stored_pictures, &c)?;
    assert!(near(old[1].colors.expect("colours").outline, PINK));
    assert_eq!(old[1].accents[0].text, loud.text);
    // A translation no longer lines up with the picture, so its accents are left alone.
    // It may keep marks that Japanese uses too, or quote a word.
    old[1].edited = true;
    for text in [
        "오늘은 즐거웠어!",
        "오늘은・즐거웠어ー!",
        "오늘은 かわいい 날",
    ] {
        old[1].text = text.into();
        old[1].accents[0].text = "오늘은".into();
        colorize(&mut old, stored_pictures, &c)?;
        assert_eq!(old[1].accents[0].text, "오늘은", "{text}");
    }
    // Japanese that was only corrected still does.
    old[1].text = rows[1].text.clone();
    colorize(&mut old, stored_pictures, &c)?;
    assert_eq!(old[1].accents[0].text, loud.text);
    let off = Settings {
        colors: false,
        doubts: true,
        ..on
    };
    let plain = pipeline_tracks(&v, &frames, &whole, &off, &mut Reader, &c, |_, _| {})?;
    assert!(plain.iter().all(|r| r.colors.is_none()));
    assert!(!ass::render(&plain)?.contains("\\1c"));
    // Two subtitles are too few to tell what is usual in this video.
    let extraction = extract_tracks(&v, &frames, &whole, &off, &mut Reader, &c, |_, _| {})?;
    assert_eq!(extraction.judged, Some(false));
    assert!(extraction.segments.iter().all(|r| r.doubt.is_none()));
    Ok(())
}
#[test]
fn emphasised_words_are_found_again_in_the_text() -> anyhow::Result<()> {
    let style = |fill| TextColors {
        fill,
        outline: TEAL,
        width: None,
    };
    let text = "猫は猫だ\n犬";
    // The second cat: three characters of three bytes come before it.
    let cat = Accent::at(text, 6..9, style(YELLOW));
    assert_eq!((&cat.text[..], cat.nth), ("猫", 1));
    let gone = Accent {
        text: "鳥".into(),
        nth: 0,
        colors: style(PINK),
    };
    let blank = Accent {
        text: String::new(),
        ..gone.clone()
    };
    let accents = [gone, cat.clone(), blank];
    let parts = [(0..6, None), (6..9, Some(1)), (9..text.len(), None)];
    assert_eq!(spans(text, &accents), parts);
    // With fewer occurrences left, the first one is used.
    assert_eq!(spans("猫", &accents), [(0..3, Some(1))]);
    let mut one = row(0., 1.);
    one.text = "{猫}は猫だ".into();
    one.accents = vec![Accent::at(&one.text, 8..11, style(YELLOW))];
    let ass = ass::render(&[one.clone()])?;
    let expected = "｛猫｝は{\\1c&H00EBFF&\\3c&HB6A82E&}猫{\\1c&HFFFFFF&\\3c&H000000&}だ";
    assert!(ass.contains(expected), "{ass}");
    // One coloured subtitle widens the outline of all; without colours the file stays as it was.
    let plain = Segment {
        accents: vec![],
        ..one.clone()
    };
    let ass = ass::render(&[one.clone(), plain.clone()])?;
    assert_eq!(ass.matches("\\pos(960,1000)\\bord6}").count(), 2, "{ass}");
    assert!(!ass::render(&[plain])?.contains("\\bord"));
    // Files from before this feature have neither field.
    let mut old = serde_json::to_value(&one)?;
    let fields = old.as_object_mut().unwrap();
    assert!(fields.remove("accents").is_some() && !fields.contains_key("colors"));
    assert!(serde_json::from_value::<Segment>(old)?.accents.is_empty());
    // Editing one style changes it everywhere in the selection and nothing else.
    let mut rows = vec![one.clone(), one.clone(), one];
    rows[1].accents[0].colors = style(PINK);
    repaint_accents(&mut rows, &[0, 1], style(YELLOW), style([1; 3]));
    let fills: Vec<_> = rows.iter().map(|r| r.accents[0].colors.fill).collect();
    assert_eq!(fills, [[1; 3], PINK, YELLOW]);
    // An outline shared with the usual text follows it.
    rows[0].colors = Some(style(WHITE));
    repaint(
        &mut rows,
        &[0],
        Some(style(WHITE)),
        Some(TextColors {
            fill: WHITE,
            outline: PINK,
            width: None,
        }),
    );
    assert_eq!(rows[0].accents[0].colors.outline, PINK);
    Ok(())
}
#[test]
fn merged_rows_keep_the_emphasis_that_still_fits() -> anyhow::Result<()> {
    let accent = |text: &str| Accent {
        text: text.into(),
        nth: 0,
        colors: TextColors {
            fill: YELLOW,
            outline: TEAL,
            width: None,
        },
    };
    let mut rows = vec![row(0., 1.), row(1., 2.)];
    rows[0].accents = vec![accent("今日")];
    rows[1].text = "今日は楽しかつた！".into();
    rows[1].accents = vec![accent("かつた")];
    rows[0].observations = 5;
    let rows = temporal::merge_selected_segments(&rows, &[0, 1])?;
    assert_eq!((rows.len(), &rows[0].text[..]), (1, TEXT));
    assert_eq!(rows[0].accents, [accent("今日")]);
    Ok(())
}
#[test]
fn outline_widths_follow_the_picture_and_stay_even() -> anyhow::Result<()> {
    let style = |outline, width| TextColors {
        fill: WHITE,
        outline,
        width,
    };
    let mut rows: Vec<_> = (0..4).map(|i| row(i as f64, i as f64 + 1.)).collect();
    rows[0].colors = Some(style(TEAL, Some(100)));
    rows[1].colors = Some(style(PINK, Some(150)));
    rows[2].colors = Some(style(TEAL, Some(100)));
    rows[1].accents = vec![
        Accent::at(TEXT, 0..6, style(TEAL, Some(100))),
        Accent::at(TEXT, 6..9, style(PINK, Some(50))),
        Accent::at(TEXT, 9..12, style(YELLOW, None)),
    ];
    let ass = ass::render(&rows)?;
    let lines: Vec<_> = ass.lines().filter(|l| l.starts_with("Dialogue")).collect();
    assert!(lines[0].contains("\\bord3.4}今日"), "{ass}");
    // Only what changes is written, and a word without a width takes the one of its row.
    let expected = "\\bord5}{\\1c&HFFFFFF&\\3c&HB6A82E&\\bord3.4}今日\
        {\\1c&HFFFFFF&\\3c&HA06EFA&\\bord1.7}は{\\1c&HFFFFFF&\\3c&H00EBFF&\\bord5}楽\
        {\\1c&HFFFFFF&\\3c&HA06EFA&}しかった！";
    assert!(lines[1].contains(expected), "{ass}");
    // A row without colours takes the usual width of the video.
    assert!(lines[3].contains("1000)\\bord3.4}今日"), "{ass}");
    // Same colours in another width are still the same speaker.
    rows[2].colors = Some(style(TEAL, Some(120)));
    let mut selected = BTreeSet::from([0]);
    select_same_colors(&rows, &mut selected);
    assert_eq!(selected, BTreeSet::from([0, 2]));
    // Changing the width of a selection keeps the colours, and accents that share the outline
    // follow.
    let (before, after) = (style(TEAL, Some(100)), style(TEAL, Some(80)));
    rows[0].accents = vec![Accent::at(
        TEXT,
        0..6,
        TextColors {
            fill: YELLOW,
            ..before
        },
    )];
    repaint(&mut rows, &[0, 1], Some(before), Some(after));
    assert_eq!(rows[0].colors, Some(after));
    assert_eq!(rows[0].accents[0].colors.width, Some(80));
    assert_eq!(rows[1].colors, Some(style(PINK, Some(80))));
    assert_eq!(rows[1].accents[0].colors.width, Some(100));
    Ok(())
}
#[test]
fn text_read_into_scenery_is_doubted_and_subtitles_are_not() -> anyhow::Result<()> {
    let letters = lettering()?;
    let none = vec![f32::MAX; letters.len()];
    // Rows 0-7 are subtitles, 8-11 were read from scenes without any.
    let mut rows: Vec<_> = (0..12).map(|i| row(i as f64, i as f64 + 1.)).collect();
    rows[9].text = "私は彼女のことが好きだった".into();
    // A translation is judged by the text it came from.
    rows[1].text = "오늘은 정말로 아주아주 즐거운 하루였답니다 여러분".into();
    rows[1].edited = true;
    rows[1].variants = vec![temporal::TextVariant {
        text: TEXT.into(),
        observations: 1,
        frame: "frame.png".into(),
        crop: "crop.png".into(),
        elapsed_ms: 1.,
        confidence: None,
        edited: false,
    }];
    let outlines = [(TEAL, 5.), (WHITE, 3.)];
    let images = |r: &Segment| {
        let time = r.start as u32;
        let on = if time < 8 { &letters } else { &none };
        let of = if time < 8 { &outlines[..] } else { &[] };
        vec![picture(on, WHITE, of, time)]
    };
    let c = AtomicBool::new(false);
    assert!(examine(&mut rows, images, false, true, &c)?);
    let doubted: Vec<_> = rows.iter().map(|r| r.doubt.is_some()).collect();
    assert_eq!(doubted, [[false; 4], [false; 4], [true; 4]].concat());
    // Only what was asked for is filled in.
    assert!(rows.iter().all(|r| r.colors.is_none()));
    assert!(notice(&rows, true).contains("4개"));
    let mut selected = BTreeSet::from([0]);
    doubt::select(&rows, &mut selected);
    assert_eq!(selected, BTreeSet::from([0, 8, 9, 10, 11]));
    // The mark survives saving and disappears when a certain reading joins.
    let json = serde_json::to_string(&rows[8])?;
    assert!(json.contains("\"doubt\":\""));
    assert_eq!(serde_json::from_str::<Segment>(&json)?.doubt, rows[8].doubt);
    assert!(!serde_json::to_string(&rows[0])?.contains("doubt"));
    let merged = temporal::merge_selected_segments(&rows, &[7, 8])?;
    assert_eq!((merged.len(), merged[7].doubt), (11, None));
    // Nothing was read there, so nothing is compared with the picture.
    let mut failed = rows.clone();
    failed[9].text = FAILED_TEXT.into();
    assert!(examine(&mut failed, images, true, true, &c)?);
    assert!(failed[9].doubt.is_none() && failed[10].doubt.is_some());
    // Letters without an outline raise no false alarm, whatever surrounds them.
    let bare = |r: &Segment| vec![picture(&letters, WHITE, &[], r.start as u32)];
    assert!(!examine(&mut rows, bare, false, true, &c)?);
    assert!(rows.iter().all(|r| r.doubt.is_none()));
    assert!(notice(&rows, false).contains("판정하지 못했습니다"));
    // Neither can rows whose pictures lost their colour.
    let gray = |r: &Segment| {
        let p = picture(&letters, WHITE, &outlines, r.start as u32);
        vec![image::DynamicImage::ImageRgb8(p).grayscale().to_rgb8()]
    };
    assert!(!examine(&mut rows, gray, false, true, &c)?);
    Ok(())
}
#[test]
fn judging_uses_amount_size_and_the_usual_style() {
    let show = |amount, height, outline| Lettering {
        amount,
        height,
        colors: TextColors {
            fill: WHITE,
            outline,
            width: Some(100),
        },
    };
    // The fixture weighs 11.2 characters, so 50 px letters have edges of about 2800 px.
    let usual = show(2800., 50., TEAL);
    let odd = |amount, height| show(amount, height, [120, 90, 60]);
    let cases = [
        (vec![usual], None),
        (vec![], Some(Doubt::NoLettering)),
        (vec![show(500., 50., TEAL)], Some(Doubt::WrongAmount)),
        // A style of its own is fine as long as it looks like a subtitle.
        (vec![odd(2800., 60.)], None),
        (vec![odd(9000., 160.)], Some(Doubt::OddStyle)),
        // Scenery may be stronger as long as the usual style is there too.
        (vec![odd(9000., 160.), usual], None),
    ];
    let mut rows: Vec<_> = (0..12).map(|i| row(i as f64, i as f64 + 1.)).collect();
    let mut shown = vec![Some(vec![usual]); 12];
    // No picture, no doubt.
    shown[11] = None;
    for (i, (found, _)) in cases.iter().enumerate() {
        shown[i] = Some(found.clone());
    }
    assert!(judge(&mut rows, &shown));
    for (i, (_, expected)) in cases.iter().enumerate() {
        assert_eq!(rows[i].doubt, *expected, "case {i}");
    }
    assert!(rows[6..].iter().all(|r| r.doubt.is_none()));
    // If hardly any row shows lettering, the video draws its subtitles in another way.
    let mut few = vec![Some(vec![]); 12];
    few[..3].fill(Some(vec![usual]));
    assert!(!judge(&mut rows, &few));
    assert!(rows.iter().all(|r| r.doubt.is_none()));
    // Neither can it be told without outlines, or with ones that compression breaks up.
    for width in [None, Some(30), Some(300)] {
        let mut l = usual;
        l.colors.width = width;
        assert!(!judge(&mut rows, &vec![Some(vec![l]); 12]), "{width:?}");
    }
    // Judging again starts afresh.
    assert!(judge(&mut rows, &vec![Some(vec![usual]); 12]));
    assert!(rows.iter().all(|r| r.doubt.is_none()));
}
#[test]
fn the_check_is_off_unless_asked_for() -> anyhow::Result<()> {
    let settings = Settings::default();
    assert!(!settings.doubts);
    let json = serde_json::to_string(&settings)?;
    assert!(!json.contains("doubts"), "stored readings keep their keys");
    let on = Settings {
        doubts: true,
        ..settings
    };
    let json = serde_json::to_vec(&on)?;
    assert!(Settings::from_json_bytes(&json)?.doubts);
    let saved = batch::Outcome::Saved {
        segments: 3,
        seconds: 1.,
        skipped: vec![],
        doubts: vec![61.5],
        translation: None,
    };
    assert!(saved.label().contains("배경 의심 1개"));
    assert!(saved.detail().unwrap().contains("00:01:01"));
    Ok(())
}
#[test]
fn a_new_choice_of_words_wins_over_the_older_ones() {
    let style = |fill| TextColors {
        fill,
        outline: TEAL,
        width: None,
    };
    // Three bytes to a character; the first one comes again at the end.
    let text = "今日は楽しい今日";
    let with = |old: std::ops::Range<usize>, new: std::ops::Range<usize>| {
        let mut one = row(0., 1.);
        one.text = text.into();
        one.colors = Some(style(WHITE));
        one.accents = vec![Accent::at(text, old, style(PINK))];
        emphasise(&mut one, new);
        let parts = spans(&one.text, &one.accents).into_iter();
        let parts = parts.filter_map(|(r, i)| Some((r, one.accents[i?].colors.fill)));
        assert_eq!(one.accents.len(), parts.clone().count(), "none is lost");
        parts.collect::<Vec<_>>()
    };
    let new = [255, 230, 0];
    // Beyond the older words: these go on in their colour.
    assert_eq!(with(0..6, 0..9), [(0..9, PINK)]);
    assert_eq!(with(3..6, 0..9), [(0..9, PINK)]);
    assert_eq!(with(0..6, 0..6), [(0..6, PINK)]);
    // Within them, or across one end: they keep the rest.
    assert_eq!(with(0..9, 3..6), [(0..3, PINK), (3..6, new), (6..9, PINK)]);
    assert_eq!(with(0..6, 3..9), [(0..3, PINK), (3..9, new)]);
    assert_eq!(with(18..24, 15..21), [(15..21, new), (21..24, PINK)]);
    // Elsewhere: both stay.
    assert_eq!(with(0..6, 18..24), [(0..6, PINK), (18..24, new)]);
    // Colours of words that are gone are used first, then the usual new one.
    let mut one = row(0., 1.);
    one.text = "오늘은 즐거웠어".into();
    one.accents = vec![Accent {
        text: "今日".into(),
        nth: 0,
        colors: style(PINK),
    }];
    emphasise(&mut one, 0..9);
    assert_eq!(one.accents, [Accent::at(&one.text, 0..9, style(PINK))]);
    // Spaces at a cut do not count as words.
    emphasise(&mut one, 0.."오늘은 즐거웠어".len());
    emphasise(&mut one, 0..9);
    let words: Vec<_> = one.accents.iter().map(|a| &a.text[..]).collect();
    assert_eq!(words, ["즐거웠어", "오늘은"]);
}
