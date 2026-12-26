//! Fonts of the saved subtitles. The Korean ones come with the app, so that they look the same
//! on a computer without them. All are under the SIL Open Font License, see assets/fonts.
//! Others can be put into a folder.
use crate::{
    ass::{FONT, LETTER},
    Segment,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::SystemTime,
};
use ttf_parser::{name_id, Face, Permissions};

pub struct Font {
    pub id: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    /// What players look for.
    pub family: &'static str,
    pub bold: bool,
    pub data: Option<&'static [u8]>,
    /// Whether its maker lets it be put into other files.
    pub embeddable: bool,
    letter: OnceLock<f32>,
    chars: OnceLock<Vec<bool>>,
}
const fn font(
    group: &'static str,
    id: &'static str,
    name: &'static str,
    family: &'static str,
    bold: bool,
    data: Option<&'static [u8]>,
) -> Font {
    Font {
        id,
        name,
        group,
        family,
        bold,
        data,
        embeddable: data.is_some(),
        letter: OnceLock::new(),
        chars: OnceLock::new(),
    }
}
macro_rules! file {
    ($name:literal) => {
        Some(include_bytes!(concat!("../assets/fonts/", $name, ".ttf")))
    };
}
/// The first one is for translated subtitles, the last one for Japanese.
#[rustfmt::skip]
pub static FONTS: [Font; 18] = [
    font("고딕", "nanum", "나눔고딕", "NanumGothic", false, file!("NanumGothic-Regular")),
    font("고딕", "nanum-bold", "나눔고딕 굵게", "NanumGothic", true, file!("NanumGothic-Bold")),
    font("굵은 제목", "black-han-sans", "검은고딕", "Black Han Sans", false, file!("BlackHanSans-Regular")),
    font("굵은 제목", "do-hyeon", "도현", "Do Hyeon", false, file!("DoHyeon-Regular")),
    font("굵은 제목", "bagel-fat", "Bagel Fat One", "Bagel Fat One", false, file!("BagelFatOne-Regular")),
    font("굵은 제목", "gasoek", "Gasoek One", "Gasoek One", false, file!("GasoekOne-Regular")),
    font("굵은 제목", "gugi", "구기", "Gugi", false, file!("Gugi-Regular")),
    font("굵은 제목", "sunflower", "Sunflower 굵게", "Sunflower", true, file!("Sunflower-Bold")),
    font("둥근 글씨·손글씨", "jua", "주아", "Jua", false, file!("Jua-Regular")),
    font("둥근 글씨·손글씨", "nanum-pen", "나눔손글씨 펜", "Nanum Pen", false, file!("NanumPenScript-Regular")),
    font("둥근 글씨·손글씨", "gaegu", "개구쟁이 굵게", "Gaegu", true, file!("Gaegu-Bold")),
    font("둥근 글씨·손글씨", "single-day", "싱글데이", "Single Day", false, file!("SingleDay-Regular")),
    font("둥근 글씨·손글씨", "cute", "귀여운 폰트", "Cute Font", false, file!("CuteFont-Regular")),
    font("붓글씨", "nanum-brush", "나눔손글씨 붓", "Nanum Brush Script", false, file!("NanumBrushScript-Regular")),
    font("붓글씨", "dokdo", "독도", "Dokdo", false, file!("Dokdo-Regular")),
    font("붓글씨", "yeon-sung", "연성", "Yeon Sung", false, file!("YeonSung-Regular")),
    font("명조", "nanum-myeongjo", "나눔명조 굵게", "NanumMyeongjo", true, file!("NanumMyeongjo-Bold")),
    font("일본어", "yu-gothic", "Yu Gothic", "Yu Gothic", false, None),
];

fn korean(c: char) -> bool {
    matches!(c, '가'..='힣' | 'ㄱ'..='ㆎ' | '\u{1100}'..='\u{11ff}')
}
/// What a subtitle file will hold. The mark of a failure is Korean, but no translation.
fn letters(rows: &[Segment]) -> impl Iterator<Item = char> + '_ {
    rows.iter().flat_map(|r| {
        let lines = r.text.lines().filter(|l| !crate::failed_line(l));
        lines.flat_map(str::chars)
    })
}
/// The room of a line, above and below the letters, that players fit into the font size.
fn line(face: &Face) -> Option<f32> {
    let os2 = face.tables().os2?;
    let line = os2.windows_ascender() as f32 - os2.windows_descender() as f32;
    (line > 0.).then_some(line)
}
impl Font {
    fn face(&self) -> Option<Face<'static>> {
        Face::parse(self.data?, 0).ok()
    }
    /// Whether players need no other font for this character.
    pub fn has(&self, c: char) -> bool {
        if self.data.is_none() {
            return !korean(c);
        }
        let known = self.chars.get_or_init(|| {
            let mut known = vec![false; 0x10000];
            if let Some(face) = self.face() {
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
        for c in letters(rows) {
            if !self.has(c) && found.insert(c) && found.len() == most {
                break;
            }
        }
        found.into_iter().collect()
    }
    /// Size of its characters among those of other fonts.
    pub fn scale(&self) -> f32 {
        let face = self.face();
        face.and_then(|f| Some(f.units_per_em() as f32 / line(&f)?))
            .map_or(1., |s| s.clamp(0.3, 2.))
    }
    /// Height of whole characters per font size.
    pub fn letter(&self) -> f32 {
        *self.letter.get_or_init(|| {
            let height = |face: &Face, c| {
                let bounds = face.glyph_bounding_box(face.glyph_index(c)?)?;
                Some((bounds.y_max as f32 - bounds.y_min as f32) / line(face)?)
            };
            let face = self.face();
            let mut heights: Vec<_> = face
                .iter()
                .flat_map(|f| "한글자막봐요뭐".chars().filter_map(|c| height(f, c)))
                .collect();
            heights.sort_by(f32::total_cmp);
            let middle = heights.get(heights.len() / 2);
            middle.map_or(LETTER, |h| h.clamp(0.3, 1.2))
        })
    }
    /// An outline, given in the units of `ass::Borders`, around characters of this size.
    pub fn outline(&self, width: f32, size: f32) -> f32 {
        width * size / FONT * self.letter() / LETTER
    }
    /// The font as a section of an ASS file: three bytes in four characters.
    pub(crate) fn embedded(&self) -> Option<String> {
        let data = self.data.filter(|_| self.embeddable)?;
        let mut out = String::with_capacity(data.len() / 3 * 4 + data.len() / 50 + 999);
        let plain = |c: &char| c.is_ascii_alphanumeric() || *c == '-';
        let name: String = self.id.chars().filter(plain).collect();
        let bold = if self.bold { "B" } else { "" };
        let _ = writeln!(out, "\n[Fonts]\nfontname: {name}_{bold}0.ttf");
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
#[derive(Clone, PartialEq, PartialOrd, Eq, Ord)]
struct File {
    path: PathBuf,
    size: u64,
    changed: Option<SystemTime>,
}
/// The fonts in a folder of the user, and why some files are not among them.
#[derive(Default)]
pub struct Own {
    files: Vec<(File, Result<&'static Font, &'static str>)>,
}
impl Own {
    pub const GROUP: &'static str = "내 폰트";
    const MOST: u64 = 60_000_000;
    /// Looks into the folder again and says whether anything changed. What was read before is
    /// kept; the few fonts of one run are never given back.
    pub fn refresh(&mut self, folder: &Path) -> bool {
        let mut found = Vec::new();
        Self::list(folder, 4, &mut found);
        found.sort();
        if found.iter().eq(self.files.iter().map(|f| &f.0)) {
            return false;
        }
        let old = std::mem::take(&mut self.files);
        let read = |file: File| match old.iter().find(|o| o.0 == file) {
            Some(same) => same.clone(),
            None => {
                let font = Self::read(folder, &file);
                (file, font)
            }
        };
        self.files = found.into_iter().map(read).collect();
        true
    }
    pub fn fonts(&self) -> Vec<&'static Font> {
        let mut seen = BTreeSet::new();
        let fonts = self.files.iter().filter_map(|f| f.1.ok());
        // Many come in two formats.
        fonts
            .filter(|f| seen.insert((f.name, f.family, f.bold)))
            .collect()
    }
    pub fn problems(&self) -> impl Iterator<Item = (String, &'static str)> + '_ {
        self.files.iter().filter_map(|(file, font)| {
            let name = file.path.file_name()?.to_string_lossy().into_owned();
            Some((name, *font.as_ref().err()?))
        })
    }
    fn kind(path: &Path) -> String {
        let kind = path.extension().unwrap_or_default();
        kind.to_string_lossy().to_lowercase()
    }
    fn list(folder: &Path, depth: usize, found: &mut Vec<File>) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            // Archives made on a Mac hold copies that are no fonts.
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') || name == "__MACOSX" {
                continue;
            }
            let Ok(about) = fs::metadata(&path) else {
                continue;
            };
            if about.is_dir() {
                if depth > 1 {
                    Self::list(&path, depth - 1, found);
                }
            } else if matches!(
                &*Self::kind(&path),
                "ttf" | "otf" | "ttc" | "woff" | "woff2" | "zip" | "7z" | "rar" | "alz" | "egg"
            ) {
                found.push(File {
                    path,
                    size: about.len(),
                    changed: about.modified().ok(),
                });
            }
        }
    }
    fn read(folder: &Path, file: &File) -> Result<&'static Font, &'static str> {
        match &*Self::kind(&file.path) {
            "ttf" | "otf" => {}
            "ttc" | "woff" | "woff2" => return Err("쓸 수 없는 형식입니다. TTF나 OTF로 받으세요."),
            _ => return Err("압축을 풀어 안에 든 TTF나 OTF를 넣으세요."),
        }
        if file.size > Self::MOST {
            return Err("60MB보다 커서 읽지 않았습니다.");
        }
        let data = fs::read(&file.path).map_err(|_| "파일을 읽지 못했습니다.")?;
        let face = Face::parse(&data, 0).map_err(|_| "폰트 파일이 아니거나 깨졌습니다.")?;
        if face.glyph_index('가').is_none() && face.glyph_index('あ').is_none() {
            return Err("한글도 일본어도 없는 폰트입니다.");
        }
        const KOREAN: u16 = 0x412;
        const ENGLISH: u16 = 0x409;
        let named = |id: u16, language: Option<u16>| {
            let names = face.names().into_iter().filter(|n| n.name_id == id);
            let mut names = names.filter(|n| language.unwrap_or(n.language_id) == n.language_id);
            // ASS separates fields with commas.
            names.find_map(|n| {
                let name = n.to_string()?.trim().to_owned();
                let usable =
                    !name.is_empty() && !name.contains(|c: char| c == ',' || c.is_control());
                usable.then_some(name)
            })
        };
        let family = named(name_id::FAMILY, Some(ENGLISH)).or_else(|| named(name_id::FAMILY, None));
        let family = family.ok_or("폰트 이름을 읽을 수 없습니다.")?;
        let name = named(name_id::FULL_NAME, Some(KOREAN))
            .or_else(|| named(name_id::FULL_NAME, None))
            .unwrap_or_else(|| family.clone());
        let path = file.path.strip_prefix(folder).unwrap_or(&file.path);
        let id = format!("own:{}", path.to_string_lossy().replace('\\', "/"));
        let bold = face.is_bold();
        let embeddable = face.permissions() != Some(Permissions::Restricted);
        Ok(Box::leak(Box::new(Font {
            embeddable,
            ..font(
                Self::GROUP,
                id.leak(),
                name.leak(),
                family.leak(),
                bold,
                Some(data.leak()),
            )
        })))
    }
}
/// How the subtitles of an ASS file look, apart from the colours of each one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// The id of a font. Without it the language of the subtitles decides.
    pub font: Option<String>,
    /// On a picture 1080 high.
    pub size: f32,
    /// One outline width for all subtitles, in thousandths of the letter height. Without it each
    /// keeps the width that was read from the picture.
    pub border: Option<u16>,
    /// Puts the font into the file.
    pub embed: bool,
}
impl Default for Look {
    fn default() -> Self {
        Self {
            font: None,
            size: FONT,
            border: None,
            embed: true,
        }
    }
}
impl Look {
    pub const SIZES: std::ops::RangeInclusive<f32> = 20.0..=120.0;
    pub const BORDERS: std::ops::RangeInclusive<u16> = 0..=400;
    pub fn chosen(&self, own: &[&'static Font]) -> Option<&'static Font> {
        let mut all = FONTS.iter().chain(own.iter().copied());
        all.find(|f| self.font.as_deref() == Some(f.id))
    }
    pub fn font(&self, own: &[&'static Font], rows: &[Segment]) -> &'static Font {
        self.chosen(own).unwrap_or_else(|| {
            let translated = letters(rows).any(korean);
            &FONTS[if translated { 0 } else { FONTS.len() - 1 }]
        })
    }
    /// A size from a file may be anything.
    pub fn size(&self) -> f32 {
        self.size.clamp(*Self::SIZES.start(), *Self::SIZES.end())
    }
    pub fn border(&self) -> Option<u16> {
        self.border.map(|w| w.min(*Self::BORDERS.end()))
    }
}
