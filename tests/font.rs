use japanese_subtitle_ocr::{
    ass, export_with,
    font::{Font, Look, Own, FONTS},
    Segment, SubtitleLane,
};
use std::{fs, path::Path};

fn row(text: &str) -> Segment {
    serde_json::from_value(serde_json::json!({
        "start": 1, "end": 2, "text": text, "model": "m", "revision": "r",
        "review": false, "frame": "", "crop": "", "elapsed_ms": 0., "confidence": null, "observations": 1,
    }))
    .unwrap()
}
fn with(font: &str) -> Look {
    Look {
        font: Some(font.into()),
        ..Look::default()
    }
}
fn render(rows: &[Segment], look: &Look) -> anyhow::Result<String> {
    ass::render_with(rows, look.font(&[], rows), look)
}
fn built_in(id: &str) -> &'static Font {
    FONTS.iter().find(|f| f.id == id).unwrap()
}
/// What a player makes of the font in a file.
fn unpack(ass: &str) -> Option<(&str, Vec<u8>)> {
    let (_, fonts) = ass.split_once("\n\n[Fonts]\nfontname: ")?;
    let (fonts, _) = fonts.split_once("\n\n[Events]\n").unwrap();
    let (name, lines) = fonts.split_once('\n').unwrap();
    let mut text = Vec::new();
    let count = lines.lines().count();
    for (i, line) in lines.lines().enumerate() {
        let last = i + 1 == count;
        assert!(line.len() == 80 || last && line.len() < 80);
        text.extend(line.bytes());
    }
    assert!(text.iter().all(|b| (33..=96).contains(b)));
    let mut data = Vec::new();
    for four in text.chunks(4) {
        assert!(four.len() > 1);
        let bits = (0..4).fold(0u32, |all, i| {
            all << 6 | four.get(i).map_or(0, |b| *b as u32 - 33)
        });
        data.extend(&bits.to_be_bytes()[1..four.len()]);
    }
    Some((name, data))
}
#[test]
fn a_file_carries_its_font_unchanged() -> anyhow::Result<()> {
    let rows = [row("한글")];
    for font in &FONTS {
        let ass = render(&rows, &with(font.id))?;
        let bold = if font.bold { -1 } else { 0 };
        let look = format!(
            ",{},42,&H00FFFFFF,&H00FFFFFF,&H00000000,&H80000000,{bold},",
            font.family
        );
        assert_eq!(ass.matches(&look).count(), 3, "{}", font.id);
        assert_eq!(
            unpack(&ass).map(|f| f.1).as_deref(),
            font.data,
            "{}",
            font.id
        );
        assert!(ass.trim_end().ends_with("한글"));
        let without = Look {
            embed: false,
            ..with(font.id)
        };
        let small = render(&rows, &without)?;
        assert!(small.len() < 2000 && small.contains(&look) && unpack(&small).is_none());
    }
    // One and two bytes are left over at the end of some.
    let left: std::collections::BTreeSet<_> = FONTS
        .iter()
        .filter_map(|f| Some(f.data?.len() % 3))
        .collect();
    assert!(left.len() > 1, "{left:?}");
    Ok(())
}
#[test]
fn the_language_decides_unless_a_font_was_chosen() -> anyhow::Result<()> {
    let family = |rows: &[Segment], look: &Look| look.font(&[], rows).family;
    let auto = Look::default();
    let japanese = [row("こんにちは"), row("世界!")];
    assert_eq!(family(&japanese, &auto), "Yu Gothic");
    assert!(ass::render(&japanese)?.contains("Style: Single,Yu Gothic,42,"));
    assert!(unpack(&ass::render(&japanese)?).is_none());
    let translated = [row("こんにちは"), row("세계!")];
    assert_eq!(family(&translated, &auto), "NanumGothic");
    assert!(unpack(&ass::render(&translated)?).is_some());
    assert_eq!(family(&translated, &with("jua")), "Jua");
    assert_eq!(family(&japanese, &with("jua")), "Jua");
    // A font that is no longer there.
    assert_eq!(family(&translated, &with("gone")), "NanumGothic");
    Ok(())
}
#[test]
fn fonts_are_what_they_say_and_may_be_passed_on() {
    for font in &FONTS {
        let Some(data) = font.data else { continue };
        let face = ttf_parser::Face::parse(data, 0).unwrap();
        let named = |id| {
            let mut names = face.names().into_iter().filter(|n| n.name_id == id);
            names.any(|n| n.to_string().as_deref() == Some(font.family))
        };
        assert!(named(1), "{}", font.id);
        assert_eq!(face.is_bold(), font.bold, "{}", font.id);
        let allowed = face.permissions();
        assert_eq!(allowed, Some(ttf_parser::Permissions::Installable));
        assert!(font.embeddable);
        let file = match font.family {
            "Nanum Pen" => "NanumPenScript".into(),
            family => family.replace(' ', ""),
        };
        let file = format!("assets/fonts/{file}-OFL.txt");
        let licence = fs::read_to_string(Path::new(&file)).unwrap();
        assert!(licence.contains("Copyright") && licence.contains("SIL OPEN FONT LICENSE"));
        assert!((0.65..=1.01).contains(&font.scale()), "{}", font.scale());
    }
}
#[test]
fn missing_characters_are_named() {
    let missing = |font: &str, text: &str| -> String {
        built_in(font)
            .missing(&[row(text), row(text)], 3)
            .iter()
            .collect()
    };
    let every: String = ('가'..='힣').collect();
    assert_eq!(missing("nanum", &every), "");
    assert_eq!(missing("nanum-bold", &every), "");
    assert_eq!(missing("nanum", "뭐…？ ♪\n「そう」"), "うそ");
    assert_eq!(missing("black-han-sans", "그래…\u{3000}좋아！"), "…！");
    assert_eq!(missing("jua", &every).chars().count(), 3);
    assert_eq!(missing("yu-gothic", "そう 그래"), "그래");
}
#[test]
fn outlines_grow_with_the_letters() -> anyhow::Result<()> {
    let mut rows = [row("字"), row("글")];
    rows[0].colors = Some(japanese_subtitle_ocr::color::TextColors {
        width: Some(100),
        ..Default::default()
    });
    let borders = |look: &Look| -> anyhow::Result<Vec<f32>> {
        let ass = render(&rows, look)?;
        let events = ass.split("[Events]").nth(1).unwrap();
        let found = events.split("\\bord").skip(1);
        Ok(found
            .map(|b| b.split('}').next().unwrap().parse().unwrap())
            .collect())
    };
    let sized = |font, size| Look { size, ..with(font) };
    // A tenth of the letters, which take up 80 % of the size in Yu Gothic.
    assert_eq!(borders(&sized("yu-gothic", 42.))?, [3.4, 3.4]);
    assert_eq!(borders(&sized("yu-gothic", 84.))?, [6.8, 6.8]);
    // Smaller letters in the same size.
    assert_eq!(borders(&sized("jua", 84.))?, [6.1, 6.1]);
    for (size, written) in [(0., 20), (1e9, 120)] {
        let ass = render(&rows, &sized("jua", size))?;
        assert!(ass.contains(&format!("Style: Left,Jua,{written},")));
    }
    Ok(())
}
#[test]
fn one_outline_for_all_is_written_once() -> anyhow::Result<()> {
    use japanese_subtitle_ocr::color::{Accent, TextColors};
    let width = |width| TextColors {
        width: Some(width),
        ..Default::default()
    };
    let mut rows = [row("字"), row("二字")];
    rows[0].colors = Some(width(100));
    rows[1].accents = vec![Accent {
        text: "字".into(),
        colors: width(300),
        nth: 0,
    }];
    let ass = |border, size| {
        let look = Look {
            border,
            size,
            ..with("yu-gothic")
        };
        render(&rows, &look)
    };
    let outline = |ass: &str| -> Vec<String> {
        let styles = ass.lines().filter(|l| l.starts_with("Style: "));
        styles
            .map(|l| l.split(',').nth(16).unwrap().into())
            .collect()
    };
    assert_eq!(ass(None, 42.)?.matches("\\bord").count(), 3);
    for (border, size, written) in [
        (200, 42., "6.7"),
        (200, 84., "13.4"),
        (1, 42., "0.5"),
        (0, 42., "0"),
        (u16::MAX, 42., "13.4"),
    ] {
        let ass = ass(Some(border), size)?;
        assert_eq!(outline(&ass), [written; 3], "{border}");
        // Only the style needs a change to try another one in a subtitle editor.
        assert!(!ass.contains("\\bord"));
    }
    Ok(())
}
#[test]
fn other_formats_have_no_font() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut row = row("한글");
    row.lane = SubtitleLane::Right;
    for (format, most) in [("srt", 100), ("txt", 100), ("json", 2000)] {
        let path = dir.path().join(format!("a.{format}"));
        export_with(&path, &[row.clone()], built_in("jua"), &Look::default())?;
        assert!(fs::metadata(&path)?.len() < most);
    }
    let path = dir.path().join("a.ass");
    export_with(&path, &[row], built_in("jua"), &Look::default())?;
    assert!(fs::read_to_string(&path)?.contains("Style: Right,Jua,42,"));
    Ok(())
}

#[test]
fn a_folder_adds_fonts() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let folder = dir.path().join("fonts");
    let mut own = Own::default();
    assert!(!own.refresh(&folder), "there is no folder yet");
    let inner = folder.join("지마켓 산스/TTF");
    fs::create_dir_all(&inner)?;
    fs::create_dir_all(folder.join("__MACOSX"))?;
    assert!(!own.refresh(&folder), "nothing in it");
    let jua = built_in("jua").data.unwrap();
    let bold = built_in("nanum-bold").data.unwrap();
    fs::write(folder.join("a.ttf"), jua)?;
    fs::write(folder.join("the same.TTF"), jua)?;
    fs::write(inner.join("b.ttf"), bold)?;
    for (name, data) in [
        ("half.otf", &jua[..5000]),
        ("no font.ttf", b"hello"),
        ("web.woff2", b""),
        ("fonts.zip", b""),
        ("읽어 보세요.txt", b""),
        ("._a.ttf", b""),
        ("__MACOSX/a.ttf", b""),
    ] {
        fs::write(folder.join(name), data)?;
    }
    assert!(own.refresh(&folder));
    let fonts = own.fonts();
    let mut found: Vec<_> = fonts.iter().map(|f| (f.id, f.family, f.bold)).collect();
    found.sort();
    let b = "own:지마켓 산스/TTF/b.ttf";
    assert_eq!(
        found,
        [("own:a.ttf", "Jua", false), (b, "NanumGothic", true)]
    );
    let mut problems: Vec<_> = own.problems().map(|p| p.0).collect();
    problems.sort();
    assert_eq!(
        problems,
        ["fonts.zip", "half.otf", "no font.ttf", "web.woff2"]
    );
    // Chosen by its place in the folder, as long as it is there.
    let rows = [row("한글")];
    let look = with(b);
    let font = look.font(&fonts, &rows);
    assert_eq!((font.group, font.data), (Own::GROUP, Some(bold)));
    assert_eq!(look.font(&[], &rows).id, "nanum");
    let ass = ass::render_with(&rows, font, &look)?;
    assert_eq!(unpack(&ass).unwrap().1, bold);
    // Only what is new is read.
    assert!(!own.refresh(&folder));
    fs::remove_file(folder.join("the same.TTF"))?;
    fs::write(folder.join("half.otf"), jua)?;
    fs::write(folder.join("a.ttf"), built_in("gugi").data.unwrap())?;
    assert!(own.refresh(&folder));
    let now = own.fonts();
    let of = |id: &str| now.iter().find(|f| f.id == id).unwrap();
    assert!(std::ptr::eq(*of(b), font));
    assert_eq!(
        (of("own:a.ttf").family, of("own:half.otf").family),
        ("Gugi", "Jua")
    );
    fs::remove_dir_all(&folder)?;
    assert!(own.refresh(&folder) && own.fonts().is_empty());
    Ok(())
}
#[test]
fn a_font_that_must_not_be_passed_on_stays_out_of_the_file() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut data = built_in("do-hyeon").data.unwrap().to_vec();
    let entry = data.windows(4).position(|w| w == b"OS/2").unwrap();
    let table = u32::from_be_bytes(data[entry + 8..entry + 12].try_into()?) as usize;
    data[table + 8..table + 10].copy_from_slice(&[0, 2]);
    fs::write(dir.path().join("a.ttf"), data)?;
    let mut own = Own::default();
    own.refresh(dir.path());
    let font = own.fonts()[0];
    assert!(!font.embeddable);
    let ass = ass::render_with(&[row("한글")], font, &Look::default())?;
    assert!(ass.contains("Style: Single,Do Hyeon,42,") && unpack(&ass).is_none());
    Ok(())
}
#[test]
fn every_built_in_font_is_its_own_choice() {
    let unique = |of: fn(&Font) -> &str| {
        let all: std::collections::BTreeSet<_> = FONTS.iter().map(of).collect();
        all.len() == FONTS.len()
    };
    assert!(unique(|f| f.id) && unique(|f| f.name));
    assert_eq!(
        (FONTS[0].id, FONTS[FONTS.len() - 1].id),
        ("nanum", "yu-gothic")
    );
    let mut groups: Vec<_> = FONTS.iter().map(|f| f.group).collect();
    groups.dedup();
    let count = groups.len();
    groups.sort();
    groups.dedup();
    assert_eq!(groups.len(), count, "each group is in one place");
}
