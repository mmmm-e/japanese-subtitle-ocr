use japanese_subtitle_ocr::{history::*, temporal::*, translate::*, *};
use std::collections::BTreeSet;
fn row(lane: SubtitleLane, start: f64, end: f64, text: &str) -> Segment {
    Segment {
        lane,
        start,
        end,
        text: text.into(),
        model: "mock".into(),
        revision: "1".into(),
        review: true,
        // Each row starts at its own frame, as in a real extraction.
        frame: format!("{start}.png").into(),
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
fn rows() -> Vec<Segment> {
    vec![
        row(SubtitleLane::Left, 0., 1., "左の台詞"),
        row(SubtitleLane::Right, 0., 1.5, "右の台詞\n二行目"),
        row(SubtitleLane::Left, 1., 2., "  "),
        row(SubtitleLane::Left, 2., 3., "また明日"),
    ]
}
/// Everything before the text: time, style and position.
fn ass_prefixes(ass: &str) -> Vec<&str> {
    ass.lines()
        .filter(|l| l.starts_with("Dialogue:"))
        .map(|l| l.split_once('}').unwrap().0)
        .collect()
}
#[test]
fn translated_lines_replace_text_and_nothing_else() -> anyhow::Result<()> {
    let mut rows = rows();
    let before = ass::render(&rows)?;
    let copied = export_text(&rows, false, false);
    assert_eq!(copied, "左の台詞\n右の台詞\\N二行目\nまた明日");
    // Translators often add blank lines, trailing newlines and CRLF.
    let pasted = "왼쪽 대사\r\n\r\n오른쪽 대사 \\N 둘째 줄\r\n내일 봐\r\n\r\n";
    let mapped = map_text(&rows, pasted)?;
    assert_eq!(apply(&mut rows, &mapped), 3);
    let after = ass::render(&rows)?;
    assert_eq!(ass_prefixes(&before), ass_prefixes(&after));
    assert!(after.contains("0:00:00.00,0:00:01.00,Left,,0,0,0,,{\\an2\\pos(480,1000)}왼쪽 대사\n"));
    assert!(after.contains("{\\an2\\pos(1440,1000)}오른쪽 대사\\N둘째 줄\n"));
    assert_eq!(rows[2].text, "  ");
    assert_eq!(rows[3].text, "내일 봐");
    // The source wording survives in the row and therefore in the JSON export.
    assert!(rows[3].edited);
    assert_eq!(rows[3].variants[0].text, "また明日");
    Ok(())
}
#[test]
fn plain_lines_must_match_one_to_one() {
    let rows = rows();
    for pasted in ["", " \n", "하나\n둘", "하나\n둘\n셋\n넷"] {
        assert!(map_text(&rows, pasted).is_err(), "{pasted:?}");
    }
}
#[test]
fn numbers_allow_partial_paste_and_catch_mistakes() -> anyhow::Result<()> {
    let rows = rows();
    let copied = export_text(&rows, true, false);
    assert_eq!(copied, "[1] 左の台詞\n[2] 右の台詞\\N二行目\n[4] また明日");
    assert_eq!(map_text(&rows, &copied)?.len(), 3);
    // Order and bracket width do not matter; an empty entry leaves its row untouched.
    assert_eq!(
        map_text(&rows, "［４］내일 봐\n[1]왼쪽\n[2]")?,
        [(0, "왼쪽".to_string()), (3, "내일 봐".to_string())]
    );
    for pasted in [
        "[1] 가\n[1] 나",
        "[3] 빈 행",
        "[0] 가",
        "[9] 가",
        "[1] 가\n번호 없음\n[4] 나",
        "[1] 가\n둘로 나뉜 줄\n마지막 줄",
    ] {
        assert!(map_text(&rows, pasted).is_err(), "{pasted:?}");
    }
    Ok(())
}
#[test]
fn subtitles_that_start_with_a_bracket_number_still_map_by_line() -> anyhow::Result<()> {
    let rows = vec![
        row(SubtitleLane::Single, 0., 1., "[3] 章"),
        row(SubtitleLane::Single, 1., 2., "次"),
    ];
    let mapped = map_text(&rows, "[3] 장\n다음")?;
    assert_eq!(mapped, [(0, "[3] 장".into()), (1, "다음".into())]);
    Ok(())
}
fn numbered_rows(count: usize) -> Vec<Segment> {
    (0..count)
        .map(|i| {
            row(
                SubtitleLane::Single,
                i as f64,
                i as f64 + 1.,
                &format!("原文{i}"),
            )
        })
        .collect()
}
/// Every translated row must still carry the source it was translated from.
fn assert_pairs(rows: &[Segment], mapping: &Mapping) {
    for (index, text) in &mapping.rows {
        assert_eq!(
            text.trim_start_matches("번역"),
            rows[*index].text.trim_start_matches("原文")
        );
    }
}
#[test]
fn deleting_or_merging_after_copy_never_shifts_translations() -> anyhow::Result<()> {
    for with_numbers in [false, true] {
        let copied = numbered_rows(10);
        let pasted = export_text(&copied, with_numbers, false).replace("原文", "번역");
        let mut rows = copied.clone();
        let mut history = History::default();
        history.remove(&mut rows, &BTreeSet::from([0, 4]));
        // An edited time or wording does not lose the row.
        rows[0].start = 1.25;
        let mapping = map_copied(&copied, &rows, &pasted)?;
        assert_eq!((mapping.rows.len(), mapping.gone), (8, 2));
        assert_pairs(&rows, &mapping);
        // Same row count, different rows: copied after merging 1+2, now 9+10 are merged.
        let copied = merge_selected_segments(&numbered_rows(10), &[0, 1])?;
        let pasted = export_text(&copied, with_numbers, false).replace("原文", "번역");
        let rows = merge_selected_segments(&numbered_rows(10), &[8, 9])?;
        assert_eq!(copied.len(), rows.len());
        let mapping = map_copied(&copied, &rows, &pasted)?;
        assert_eq!((mapping.rows.len(), mapping.gone), (6, 3));
        assert_pairs(&rows, &mapping);
    }
    // Another video or sampling rate shares no frames with the copied table.
    let copied = numbered_rows(3);
    let mut other = numbered_rows(3);
    for row in &mut other {
        row.frame = format!("other-{}.png", row.start).into();
    }
    assert!(map_copied(&copied, &other, &export_text(&copied, true, false)).is_err());
    Ok(())
}
#[test]
fn hand_corrected_original_survives_translation_and_merging() -> anyhow::Result<()> {
    let mut rows = numbered_rows(2);
    rows[0].text = "直した原文".into();
    preserve_edit(&mut rows[0], "原文0");
    apply(&mut rows, &[(0, "번역0".into()), (1, "번역0".into())]);
    let kept: Vec<_> = rows[0].variants.iter().map(|v| v.text.as_str()).collect();
    assert_eq!(kept, ["原文0", "直した原文"]);
    let merged = merge_selected_segments(&rows, &[0, 1])?;
    assert_eq!(merged[0].text, "번역0");
    Ok(())
}
#[test]
fn emphasis_moves_to_the_translated_words() -> anyhow::Result<()> {
    use color::{Accent, TextColors};
    let style = |v| TextColors {
        fill: [v; 3],
        outline: [0; 3],
        width: None,
    };
    let mut rows = rows();
    let accent = |text: &str, word: &str, colors| {
        let start = text.find(word).unwrap();
        Accent::at(text, start..start + word.len(), colors)
    };
    rows[0].accents = vec![accent("左の台詞", "台詞", style(1))];
    rows[1].accents = vec![
        accent("右の台詞\n二行目", "右", style(2)),
        accent("右の台詞\n二行目", "二行目", style(3)),
    ];
    assert_eq!(
        export_text(&rows, false, true),
        "左の<c1>台詞</c1>\n<c1>右</c1>の台詞\\N<c2>二行目</c2>\nまた明日"
    );
    assert_eq!(
        export_text(&rows, false, false).lines().next(),
        Some("左の台詞")
    );
    // Order may change, spaces and fullwidth brackets creep in, and a word may be split.
    let pasted = "왼쪽 <c1> 대사 </c1>야\n\
        ＜C2＞둘째 줄＜/C2＞은 <c1>오른\\N쪽</c1> 대사\n<c1>내일</c1> 봐";
    let mapped = map_text(&rows, pasted)?;
    assert_eq!(plain(&mapped[0].1, &rows[0]), "왼쪽 대사야");
    assert_eq!(apply(&mut rows, &mapped), 3);
    assert_eq!(rows[0].text, "왼쪽 대사야");
    assert_eq!(rows[0].accents, [accent("왼쪽 대사야", "대사", style(1))]);
    assert_eq!(rows[1].text, "둘째 줄은 오른\n쪽 대사");
    let words: Vec<_> = rows[1]
        .accents
        .iter()
        .map(|a| (&a.text[..], a.colors))
        .collect();
    let expected = [("오른", style(2)), ("쪽", style(2)), ("둘째 줄", style(3))];
    assert_eq!(words, expected);
    // A subtitle without emphasis has no markers, so the text is taken literally.
    assert_eq!(rows[3].text, "<c1>내일</c1> 봐");
    // Without markers the old words stay listed and colour nothing.
    apply(&mut rows, &[(0, "표시 없음".into())]);
    assert_eq!(rows[0].accents[0].text, "대사");
    assert!(!ass::render(&rows)?.contains("{\\1c&H010101&"));
    for odd in [
        "<c1>가",
        "가</c1>",
        "<c1></c1>가",
        "<c9>가</c9>",
        "<c1",
        "<>",
        "＜",
    ] {
        apply(&mut rows, &[(0, odd.into())]);
        assert!(!rows[0].text.contains("c1>"), "{odd}");
    }
    Ok(())
}
