use japanese_subtitle_ocr::{
    ass, export_with,
    font::{Look, FONTS},
    Segment, SubtitleLane,
};
use std::path::Path;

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
        let ass = ass::render_with(&rows, &with(font.id))?;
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
        let small = ass::render_with(&rows, &without)?;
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
    let family = |rows: &[Segment], look: &Look| look.font(rows).family;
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
        let file = format!("assets/fonts/{}-OFL.txt", font.family.replace(' ', ""));
        let licence = std::fs::read_to_string(Path::new(&file)).unwrap();
        assert!(licence.contains("Copyright") && licence.contains("SIL OPEN FONT LICENSE"));
        assert!((0.85..=1.0).contains(&font.scale()), "{}", font.scale());
    }
}
#[test]
fn missing_characters_are_named() {
    let missing = |font: &str, text: &str| -> String {
        let font = with(font).font(&[]);
        font.missing(&[row(text), row(text)], 3).iter().collect()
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
        let ass = ass::render_with(&rows, look)?;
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
        let ass = ass::render_with(&rows, &sized("jua", size))?;
        assert!(ass.contains(&format!("Style: Left,Jua,{written},")));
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
        export_with(&path, &[row.clone()], &with("jua"))?;
        assert!(std::fs::metadata(&path)?.len() < most);
    }
    let path = dir.path().join("a.ass");
    export_with(&path, &[row], &with("jua"))?;
    assert!(std::fs::read_to_string(&path)?.contains("Style: Right,Jua,42,"));
    Ok(())
}
