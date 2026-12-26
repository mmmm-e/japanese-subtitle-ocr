//! Doubts whether a subtitle is really in the picture. OCR models read letters into folds,
//! foliage and patterns; lettering drawn on a video looks different from all of these.
use crate::{
    color::{same_style, TextColors},
    Segment,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Why a subtitle may be scenery read as text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Doubt {
    NoLettering,
    WrongAmount,
    OddStyle,
}
impl Doubt {
    pub fn label(self) -> &'static str {
        match self {
            Self::NoLettering => "글자가 안 보임",
            Self::WrongAmount => "글자 수와 획이 안 맞음",
            Self::OddStyle => "다른 자막과 모양이 다름",
        }
    }
    pub fn reason(self) -> &'static str {
        match self {
            Self::NoLettering => "화면에서 테두리를 두른 글자를 찾지 못했습니다.",
            Self::WrongAmount => "읽은 글자 수와 화면에 보이는 획의 양이 맞지 않습니다.",
            Self::OddStyle => "이 영상의 다른 자막과 색과 크기가 다릅니다.",
        }
    }
}
/// What a picture shows that looks like drawn lettering.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lettering {
    /// Length of the letter edges that have one colour all around them, in pixels.
    pub amount: f32,
    /// Height of its characters, in pixels.
    pub height: f32,
    pub colors: TextColors,
}
/// Edge length per character and height. Real subtitles gather between 4 and 7, whatever their
/// size and length.
const AMOUNT: std::ops::Range<f32> = 2.2..18.;
/// The same for a style that hardly occurs in the video, where scenery is the likelier reason.
const ODD_AMOUNT: std::ops::Range<f32> = 3.6..9.;
/// Character height compared with the usual one of the video.
const HEIGHT: std::ops::Range<f32> = 0.5..2.2;
const ODD_HEIGHT: std::ops::Range<f32> = 0.6..1.7;
/// Widest outline to expect, in thousandths of the letter height. Around letters without an
/// outline the scenery is taken for one, which is wider or has no clear width.
const OUTLINE: u16 = 220;
/// Thinnest outline to rely on, in pixels. Compression breaks thinner ones up, so that real
/// subtitles show too little lettering.
const THIN: f32 = 2.;
/// How many characters of average density a text has. Marks and spaces show next to nothing.
fn weight(text: &str) -> f32 {
    let of = |c: char| match c {
        '\u{4e00}'..='\u{9fff}' | '々' => 1.6,
        c if c.is_alphanumeric() || c == 'ー' => 1.,
        _ => 0.,
    };
    text.chars().map(of).sum::<f32>().max(0.5)
}
/// The text as it was read from the picture, before corrections and translation.
fn reading(row: &Segment) -> &str {
    let first = row.variants.first().filter(|_| row.edited);
    first.map_or(&row.text, |v| &v.text)
}
/// Compares every row with what its picture shows, strongest style first, and with the other
/// rows. Rows without a picture are left without a doubt. Returns false, with no doubts at all,
/// if the subtitles of this video are not drawn in a way that can be recognised, such as
/// without outlines or with very thin ones.
pub fn judge(rows: &mut [Segment], shown: &[Option<Vec<Lettering>>]) -> bool {
    for row in rows.iter_mut() {
        row.doubt = None;
    }
    let amount =
        |row: &Segment, l: &Lettering| l.amount / (l.height.max(1.) * weight(reading(row)));
    // Rows that look like subtitles by themselves, by their strongest style.
    let plain: Vec<Lettering> = rows
        .iter()
        .zip(shown)
        .filter_map(|(row, l)| Some((row, *l.as_ref()?.first()?)))
        .filter(|(row, l)| AMOUNT.contains(&amount(row, l)))
        .map(|(_, l)| l)
        .collect();
    // The subtitles of a video share a few styles; scenery comes in all kinds.
    let common = (plain.len() / 25).max(2);
    let usual = |l: &Lettering| {
        let same = plain.iter().filter(|o| same_style(o.colors, l.colors));
        same.count() > common
    };
    let common_ones: Vec<&Lettering> = plain.iter().filter(|l| usual(l)).collect();
    let outlined = common_ones
        .iter()
        .filter(|l| {
            let width = l.colors.width;
            width.is_some_and(|w| w <= OUTLINE && w as f32 * l.height / 1000. >= THIN)
        })
        .count();
    let few = common_ones.len() * 3 < shown.iter().flatten().count();
    if common_ones.is_empty() || few || outlined * 2 < common_ones.len() {
        return false;
    }
    let mut heights: Vec<f32> = common_ones.iter().map(|l| l.height).collect();
    heights.sort_by(f32::total_cmp);
    let height = heights.get(heights.len() / 2).copied().unwrap_or(1.);
    for (row, shown) in rows.iter_mut().zip(shown) {
        let Some(shown) = shown else {
            continue;
        };
        let Some(first) = shown.first() else {
            row.doubt = Some(Doubt::NoLettering);
            continue;
        };
        // Behind a very short subtitle the scenery can be the stronger reading.
        let fits = |l: &Lettering| {
            usual(l) && AMOUNT.contains(&amount(row, l)) && HEIGHT.contains(&(l.height / height))
        };
        if shown.iter().any(fits) {
            continue;
        }
        let amount = amount(row, first);
        row.doubt = if !AMOUNT.contains(&amount) {
            Some(Doubt::WrongAmount)
        } else if usual(first)
            || !ODD_AMOUNT.contains(&amount)
            || !ODD_HEIGHT.contains(&(first.height / height))
        {
            Some(Doubt::OddStyle)
        } else {
            None
        };
    }
    true
}
/// Sums up a check for the user.
pub fn notice(rows: &[Segment], judged: bool) -> String {
    if !judged {
        return "배경 오인식은 판정하지 못했습니다. 자막이 너무 적거나, 자막에 테두리가 없거나 아주 얇거나, 흑백 이미지로 추출한 결과입니다.".into();
    }
    match rows.iter().filter(|r| r.doubt.is_some()).count() {
        0 => "배경을 글자로 읽은 것으로 보이는 자막은 없습니다.".into(),
        n => format!("배경을 글자로 잘못 읽은 것으로 의심되는 자막이 {n}개 있습니다. ‘의심 행 모두 선택’으로 골라 확인한 뒤 지우세요."),
    }
}
/// Extends the selection to every row with a doubt.
pub fn select(rows: &[Segment], selected: &mut BTreeSet<usize>) {
    selected.extend((0..rows.len()).filter(|&i| rows[i].doubt.is_some()));
}
