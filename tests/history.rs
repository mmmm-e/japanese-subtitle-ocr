use japanese_subtitle_ocr::{history::*, *};
use std::collections::BTreeSet;
fn rows(texts: &[&str]) -> Vec<Segment> {
    texts
        .iter()
        .enumerate()
        .map(|(i, text)| Segment {
            lane: SubtitleLane::Single,
            start: i as f64,
            end: i as f64 + 1.,
            text: (*text).into(),
            model: "mock".into(),
            revision: "1".into(),
            review: true,
            frame: format!("{i}.png").into(),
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
        })
        .collect()
}
fn texts(rows: &[Segment]) -> Vec<&str> {
    rows.iter().map(|r| r.text.as_str()).collect()
}
#[test]
fn deletions_are_undone_in_order_and_keep_later_edits() {
    let mut table = rows(&["a", "b", "c", "d", "e"]);
    let mut history = History::default();
    assert_eq!(history.remove(&mut table, &BTreeSet::from([1, 3])), 2);
    assert_eq!(history.remove(&mut table, &BTreeSet::from([0])), 1);
    assert_eq!(texts(&table), ["c", "e"]);
    table[0].text = "c 수정".into();
    assert_eq!(history.label().unwrap(), "자막 1개 삭제");
    history.undo(&mut table);
    assert_eq!(texts(&table), ["a", "c 수정", "e"]);
    history.undo(&mut table);
    assert_eq!(texts(&table), ["a", "b", "c 수정", "d", "e"]);
    assert!(history.undo(&mut table).is_none());
}
#[test]
fn a_rebuilt_table_and_a_deletion_unwind_together() {
    let mut table = rows(&["a", "b", "c"]);
    let mut history = History::default();
    history.remove(&mut table, &BTreeSet::from([0]));
    history.replaced("번역 적용", table.clone());
    table[0].text = "번역".into();
    history.remove(&mut table, &BTreeSet::from([0, 1]));
    assert!(table.is_empty());
    for _ in 0..3 {
        history.undo(&mut table);
    }
    assert_eq!(texts(&table), ["a", "b", "c"]);
    // Out-of-range or empty selections do nothing and add no undo step.
    assert_eq!(history.remove(&mut table, &BTreeSet::from([9])), 0);
    assert!(history.label().is_none());
}
#[test]
fn repeated_phantom_text_can_be_selected_at_once() {
    let table = rows(&["．．．", "今日は", "．．． ", "明日", "．．．"]);
    let mut selected = BTreeSet::from([0]);
    select_same_text(&table, &mut selected);
    assert_eq!(selected, BTreeSet::from([0, 2, 4]));
}
