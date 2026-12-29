//! Hands out subtitle text alone for translation and maps the translated lines back.
//! Times, lanes and positions never leave the app, so they cannot be damaged.
use crate::{
    color::{spans, Accent},
    temporal, without_failures, Segment,
};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// A line break inside one subtitle, written the way ASS does. Each subtitle must stay on
/// one line because the line is what ties a translation to its row.
const BREAK: &str = "\\N";

fn join_lines<'a>(lines: impl Iterator<Item = &'a str>, separator: &str) -> String {
    lines
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(separator)
}
fn encode(text: &str) -> String {
    join_lines(text.lines(), BREAK)
}
pub(crate) fn decode(line: &str) -> String {
    let line = line.replace("\\n", BREAK).replace("＼N", BREAK);
    join_lines(line.split(BREAK), "\n")
}
/// Reads `[12] text`, including the fullwidth forms translators tend to produce.
pub(crate) fn numbered(line: &str) -> Option<(usize, &str)> {
    let rest = line.strip_prefix(['[', '［', '【'])?;
    let (digits, text) = rest.split_once([']', '］', '】'])?;
    let digits: String = digits
        .trim()
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
            c => c,
        })
        .collect();
    Some((digits.parse().ok()?, text))
}
/// Wraps emphasised words as `<c1>words</c1>`, a form translators carry over.
fn mark(row: &Segment) -> String {
    let parts = spans(&row.text, &row.accents).into_iter();
    parts
        .map(|(range, accent)| match accent {
            Some(i) => format!("<c{0}>{1}</c{0}>", i + 1, &row.text[range]),
            None => row.text[range].into(),
        })
        .collect()
}
/// Reads `<c1>` or `</c1>` at the start of a text, including fullwidth forms and spaces.
/// Returns the number, whether it closes, and the length.
fn marker(text: &str) -> Option<(usize, bool, usize)> {
    let inner = text.strip_prefix(['<', '＜'])?;
    let end = text.find(['>', '＞'])?;
    let inner = &inner[..end.checked_sub(text.len() - inner.len())?];
    let inner: String = inner.chars().filter(|c| !c.is_whitespace()).collect();
    let (closes, name) = match inner.strip_prefix(['/', '／']) {
        Some(name) => (true, name),
        None => (false, &inner[..]),
    };
    let number = name.strip_prefix(['c', 'C', 'ｃ', 'Ｃ'])?;
    let length = end + text[end..].chars().next()?.len_utf8();
    Some((number.parse().ok()?, closes, length))
}
/// Takes the markers out of a translated line and returns where the words of each accent
/// went. Only the numbers the subtitle has count as markers.
fn unmark(line: &str, accents: usize) -> (String, Vec<(usize, std::ops::Range<usize>)>) {
    let mut text = String::new();
    let mut words: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
    let mut open: Option<(usize, usize)> = None;
    let mut rest = line;
    // Translators like to put spaces inside the markers.
    let mut padded = false;
    while let Some(c) = rest.chars().next() {
        let found = marker(rest).filter(|(n, _, _)| (1..=accents).contains(n));
        let Some((n, _, length)) = found else {
            text.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        };
        if let Some((n, start)) = open.take() {
            let kept = start + text[start..].trim_end().len();
            if padded {
                text.truncate(kept);
            }
            words.push((n, start..kept));
        }
        rest = &rest[length..];
        if !found.is_some_and(|f| f.1) {
            let inner = rest.trim_start_matches([' ', '　']);
            padded = inner.len() < rest.len();
            if padded && !text.is_empty() && !text.ends_with(char::is_whitespace) {
                text.push(' ');
            }
            rest = inner;
            open = Some((n, text.len()));
        }
    }
    if let Some((n, start)) = open {
        words.push((n, start..text.len()));
    }
    (text, words)
}
/// A translated line as it will appear in the subtitle.
pub fn plain(line: &str, row: &Segment) -> String {
    unmark(line, row.accents.len()).0
}
/// Whether there is anything to translate.
pub(crate) fn has_text(row: &Segment) -> bool {
    !encode(&without_failures(&row.text)).is_empty()
}
/// A subtitle before its translation, so that it can be translated again from there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Original {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accents: Vec<Accent>,
}
/// The wording to translate, on one line and with marks.
pub(crate) fn source(row: &Segment) -> String {
    encode(&mark(row))
}
pub fn is_translated(row: &Segment) -> bool {
    row.original.as_ref().is_some_and(|o| o.text != row.text)
}
/// Puts back what a row said before it was translated. The translation stays a candidate.
pub(crate) fn restore(row: &mut Segment) {
    if !is_translated(row) {
        return;
    }
    if let Some(original) = row.original.take() {
        let translation = std::mem::replace(&mut row.text, original.text);
        row.accents = original.accents;
        temporal::keep_candidate(row, &translation);
    }
}
/// One line per subtitle in table order. Rows without text are left out. Marks keep the
/// colours of emphasised words with their translation.
pub fn export_text(rows: &[Segment], with_numbers: bool, with_marks: bool) -> String {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| has_text(row))
        .map(|(i, row)| match with_marks {
            true => (i + 1, source(row)),
            false => (i + 1, encode(&row.text)),
        })
        .map(|(n, line)| {
            if with_numbers {
                format!("[{n}] {line}")
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}
/// Pairs pasted lines with row indexes. Numbered lines may cover only some rows; plain
/// lines must match one to one, since a missing line would silently shift all the others.
pub fn map_text(rows: &[Segment], pasted: &str) -> Result<Vec<(usize, String)>> {
    let targets: Vec<usize> = (0..rows.len()).filter(|&i| has_text(&rows[i])).collect();
    let lines: Vec<&str> = pasted
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        bail!("붙여넣은 번역이 없습니다.");
    }
    // One number is enough: falling back to line order would hide a broken numbered paste.
    // Subtitles that themselves start with "[3]" do not count as numbering.
    let marked = lines.iter().filter(|l| numbered(l).is_some()).count();
    let native = targets
        .iter()
        .filter(|&&i| numbered(&encode(&rows[i].text)).is_some())
        .count();
    if marked > native {
        let mut mapped = BTreeMap::new();
        for line in lines {
            let (n, text) =
                numbered(line).with_context(|| format!("번호가 없는 줄이 있습니다: {line}"))?;
            let index = n
                .checked_sub(1)
                .filter(|i| targets.binary_search(i).is_ok())
                .with_context(|| format!("[{n}]번 자막이 현재 결과에 없습니다."))?;
            let text = decode(text);
            if text.is_empty() {
                continue;
            }
            if mapped.insert(index, text).is_some() {
                bail!("[{n}] 번호가 두 번 나옵니다.");
            }
        }
        return Ok(mapped.into_iter().collect());
    }
    let texts: Vec<_> = lines
        .iter()
        .map(|l| decode(l))
        .filter(|t| !t.is_empty())
        .collect();
    if texts.len() != targets.len() {
        bail!(
            "자막은 {}개인데 붙여넣은 번역은 {}줄이라 짝을 맞출 수 없습니다. 줄이 합쳐지거나 빠졌는지 확인하거나, ‘번호 붙이기’를 켜고 다시 복사해 번역하세요.",
            targets.len(),
            texts.len()
        );
    }
    Ok(targets.into_iter().zip(texts).collect())
}
pub struct Mapping {
    pub rows: Vec<(usize, String)>,
    /// Translated lines whose row was deleted or merged since the text was copied.
    pub gone: usize,
}
/// What a row was read from. Unlike text and times the user cannot edit this, and merging
/// rows changes it.
fn origin(row: &Segment) -> impl std::hash::Hash + Eq + '_ {
    (row.lane as u8, &row.frame, &row.crop, row.observations)
}
/// Maps lines through the table as it was when copied, so deleting, merging or reloading
/// rows in the meantime can never shift a translation onto another subtitle.
pub fn map_copied(copied: &[Segment], current: &[Segment], pasted: &str) -> Result<Mapping> {
    let mapped = map_text(copied, pasted)?;
    let mut places = HashMap::new();
    for (index, row) in current.iter().enumerate() {
        places
            .entry(origin(row))
            .and_modify(|place| *place = None)
            .or_insert(Some(index));
    }
    let total = mapped.len();
    let rows: Vec<_> = mapped
        .into_iter()
        .filter_map(|(index, text)| {
            let place = places.get(&origin(&copied[index])).copied().flatten()?;
            Some((place, text))
        })
        .collect();
    if rows.is_empty() && total > 0 {
        bail!("복사했던 자막이 현재 결과에 없습니다. 지금 결과에서 다시 복사해 번역하세요.");
    }
    Ok(Mapping {
        gone: total - rows.len(),
        rows,
    })
}
/// Replaces text only. The previous wording stays with the row as a candidate.
pub fn apply(rows: &mut [Segment], mapped: &[(usize, String)]) -> usize {
    let mut changed = 0;
    for (index, text) in mapped {
        let row = &mut rows[*index];
        let (text, words) = unmark(text, row.accents.len());
        if row.text != text {
            if !is_translated(row) {
                row.original = Some(Original {
                    text: row.text.clone(),
                    accents: row.accents.clone(),
                });
            }
            let mut accents = Vec::new();
            for (i, old) in row.accents.iter().enumerate() {
                let of = words.iter().filter(|w| w.0 == i + 1);
                let before = accents.len();
                for (_, range) in of {
                    // An accent stays within one line.
                    let mut at = range.start;
                    for line in text[range.clone()].split('\n') {
                        if !line.trim().is_empty() {
                            accents.push(Accent::at(&text, at..at + line.len(), old.colors));
                        }
                        at += line.len() + 1;
                    }
                }
                // Without a marker the words stay listed, so they can be chosen by hand.
                if accents.len() == before {
                    accents.push(old.clone());
                }
            }
            row.accents = accents;
            let source = std::mem::replace(&mut row.text, text);
            temporal::preserve_edit(row, &source);
            temporal::keep_candidate(row, &source);
            // Otherwise a hand-corrected original would win over its translation in a merge.
            for candidate in &mut row.variants {
                candidate.edited = false;
            }
            changed += 1;
        }
    }
    changed
}
