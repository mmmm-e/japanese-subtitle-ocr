//! Fonts of the saved subtitles. The Korean ones come with the app, so that they look the same
//! on a computer without them. All are under the SIL Open Font License, see assets/fonts.
use crate::{
    ass::{FONT, LETTER},
    Segment,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt::Write, sync::OnceLock};

pub struct Font {
    pub id: &'static str,
    pub name: &'static str,
    /// What players look for.
    pub family: &'static str,
    pub bold: bool,
    /// Height of whole characters per font size.
    letter: f32,
    pub data: Option<&'static [u8]>,
    chars: OnceLock<Vec<bool>>,
}
macro_rules! font {
    ($id:literal, $name:literal, $family:literal, $bold:literal, $letter:expr, file $file:literal) => {
        font!(
            $id,
            $name,
            $family,
            $bold,
            $letter,
            Some(include_bytes!(concat!("../assets/fonts/", $file)))
        )
    };
    ($id:literal, $name:literal, $family:literal, $bold:literal, $letter:expr, $data:expr) => {
        Font {
            id: $id,
            name: $name,
            family: $family,
            bold: $bold,
            letter: $letter,
            data: $data,
            chars: OnceLock::new(),
        }
    };
}
#[rustfmt::skip]
pub static FONTS: [Font; 6] = [
    font!("nanum", "나눔고딕", "NanumGothic", false, 0.84, file "NanumGothic-Regular.ttf"),
    font!("nanum-bold", "나눔고딕 굵게", "NanumGothic", true, 0.84, file "NanumGothic-Bold.ttf"),
    font!("black-han-sans", "검은고딕", "Black Han Sans", false, 0.75, file "BlackHanSans-Regular.ttf"),
    font!("do-hyeon", "도현", "Do Hyeon", false, 0.76, file "DoHyeon-Regular.ttf"),
    font!("jua", "주아", "Jua", false, 0.72, file "Jua-Regular.ttf"),
    font!("yu-gothic", "Yu Gothic · 일본어", "Yu Gothic", false, LETTER, None),
];

fn korean(c: char) -> bool {
    matches!(c, '가'..='힣' | 'ㄱ'..='ㆎ' | '\u{1100}'..='\u{11ff}')
}
impl Font {
    /// Whether players need no other font for this character.
    pub fn has(&self, c: char) -> bool {
        let Some(data) = self.data else {
            return !korean(c);
        };
        let known = self.chars.get_or_init(|| {
            let mut known = vec![false; 0x10000];
            if let Ok(face) = ttf_parser::Face::parse(data, 0) {
                for (code, known) in (0..).zip(&mut known) {
                    let c = char::from_u32(code);
                    *known = c.is_some_and(|c| face.glyph_index(c).is_some());
                }
            }
            known
        });
        c.is_control() || c.is_whitespace() || known.get(c as usize).is_some_and(|k| *k)
    }
    /// The first characters of the subtitles that are drawn with another font.
    pub fn missing(&self, rows: &[Segment], most: usize) -> Vec<char> {
        let mut found = BTreeSet::new();
        for c in rows.iter().flat_map(|r| r.text.chars()) {
            if !self.has(c) && found.insert(c) && found.len() == most {
                break;
            }
        }
        found.into_iter().collect()
    }
    /// Size of its characters among those of other fonts. Players fit the whole line, with the
    /// room above and below, into the font size.
    pub fn scale(&self) -> f32 {
        let face = self
            .data
            .and_then(|data| ttf_parser::Face::parse(data, 0).ok());
        face.and_then(|f| {
            let os2 = f.tables().os2?;
            let line = os2.windows_ascender() as f32 - os2.windows_descender() as f32;
            Some(f.units_per_em() as f32 / line)
        })
        .unwrap_or(1.)
    }
    /// An outline, given in the units of `ass::Borders`, around characters of this size.
    pub fn outline(&self, width: f32, size: f32) -> f32 {
        width * size / FONT * self.letter / LETTER
    }
    /// The font as a section of an ASS file: three bytes in four characters.
    pub(crate) fn embedded(&self) -> Option<String> {
        let data = self.data?;
        let mut out = String::with_capacity(data.len() / 3 * 4 + data.len() / 50 + 99);
        let bold = if self.bold { "B" } else { "" };
        let _ = writeln!(out, "\n[Fonts]\nfontname: {}_{bold}0.ttf", self.id);
        // Lines hold 80 characters.
        for line in data.chunks(60) {
            for part in line.chunks(3) {
                let byte = |i: usize| *part.get(i).unwrap_or(&0) as u32;
                let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
                for i in 0..=part.len() {
                    out.push((33 + (bits >> (18 - 6 * i) & 63) as u8) as char);
                }
            }
            out.push('\n');
        }
        Some(out)
    }
}
/// How the subtitles of an ASS file look, apart from the colours of each one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// One of `FONTS`. Without it the language of the subtitles decides.
    pub font: Option<String>,
    /// On a picture 1080 high.
    pub size: f32,
    /// Puts the font into the file.
    pub embed: bool,
}
impl Default for Look {
    fn default() -> Self {
        Self {
            font: None,
            size: FONT,
            embed: true,
        }
    }
}
impl Look {
    pub const SIZES: std::ops::RangeInclusive<f32> = 20.0..=120.0;
    pub fn chosen(&self) -> Option<&'static Font> {
        FONTS.iter().find(|f| self.font.as_deref() == Some(f.id))
    }
    pub fn font(&self, rows: &[Segment]) -> &'static Font {
        self.chosen().unwrap_or_else(|| {
            let translated = rows.iter().any(|r| r.text.chars().any(korean));
            &FONTS[if translated { 0 } else { FONTS.len() - 1 }]
        })
    }
    /// A size from a file may be anything.
    pub fn size(&self) -> f32 {
        self.size.clamp(*Self::SIZES.start(), *Self::SIZES.end())
    }
}
