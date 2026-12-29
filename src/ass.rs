use crate::{
    color::{spans, usual_width, TextColors},
    font::{Font, Look},
    validate_segments, Segment, SubtitleLane,
};
use anyhow::Result;
use std::fmt::Write;

fn timestamp(cs: u64) -> String {
    format!(
        "{}:{:02}:{:02}.{:02}",
        cs / 360000,
        cs / 6000 % 60,
        cs / 100 % 60,
        cs % 100
    )
}
/// ASS treats braces and backslash escapes as formatting. Render literal OCR
/// punctuation with fullwidth equivalents; the original is preserved in JSON.
fn text(value: &str) -> String {
    value
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter_map(|c| match c {
            '\n' => Some("\\N".into()),
            '\\' => Some("＼".into()),
            '{' => Some("｛".into()),
            '}' => Some("｝".into()),
            '\t' => Some(" ".into()),
            c if c.is_control() => None,
            c => Some(c.to_string()),
        })
        .collect()
}
/// ASS writes colours as blue, green, red.
fn tag([r, g, b]: [u8; 3]) -> String {
    format!("&H{b:02X}{g:02X}{r:02X}&")
}
fn tags(colors: TextColors) -> String {
    format!("\\1c{}\\3c{}", tag(colors.fill), tag(colors.outline))
}
/// The text with colour and outline changes around emphasised words.
fn colored(row: &Segment, border_of: impl Fn(Option<usize>) -> f32) -> String {
    let usual = row.colors.unwrap_or_default();
    let mut current = (usual, border_of(None));
    let mut out = String::new();
    for (range, accent) in spans(&row.text, &row.accents) {
        let colors = accent.map_or(usual, |i| row.accents[i].colors);
        let border = border_of(accent);
        let mut change = String::new();
        if (colors.fill, colors.outline) != (current.0.fill, current.0.outline) {
            change += &tags(colors);
        }
        if border != current.1 {
            change += &format!("\\bord{border}");
        }
        if !change.is_empty() {
            out += &format!("{{{change}}}");
        }
        current = (colors, border);
        out += &text(&row.text[range]);
    }
    out
}
/// Usual font size and outline width of the styles, on a picture 1080 high.
pub const FONT: f32 = 42.;
const OUTLINE: f32 = 2.;
/// Height of whole characters per font size. Fonts differ a little.
pub(crate) const LETTER: f32 = 0.8;
/// The outline of the styles in thousandths of the letter height, like a measured one.
pub const USUAL_WIDTH: u16 = (OUTLINE / (LETTER * FONT) * 1000.) as u16 + 1;
/// Outline widths of the subtitles in one file, in the units of the usual font size.
pub struct Borders {
    /// The same for all, whatever the subtitles say.
    all: Option<u16>,
    usual: Option<u16>,
}
impl Borders {
    pub fn new(rows: &[Segment], look: &Look) -> Self {
        Self {
            all: look.border(),
            usual: usual_width(rows),
        }
    }
    /// The width around a row, or around one of its accents.
    pub fn of(&self, row: &Segment, accent: Option<usize>) -> f32 {
        if self.all == Some(0) {
            return 0.;
        }
        let own = accent.and_then(|i| row.accents[i].colors.width);
        let own = own.or(row.colors.and_then(|c| c.width));
        let width = self.all.or(own).or(self.usual);
        width.map_or(OUTLINE, |w| {
            (w as f32 / 1000. * LETTER * FONT * 10.).round().max(5.) / 10.
        })
    }
}
pub fn render(rows: &[Segment]) -> Result<String> {
    let look = Look::default();
    render_with(rows, look.font(&[], rows), &look)
}
pub fn render_with(rows: &[Segment], font: &Font, look: &Look) -> Result<String> {
    validate_segments(rows)?;
    let size = look.size();
    let bold = if font.bold { -1 } else { 0 };
    let outline = |width: f32| {
        // None at all is a choice, but a thin one must not vanish.
        let least = if width == 0. { 0. } else { 5. };
        (font.outline(width, size) * 10.).round().max(least) / 10.
    };
    let borders = Borders::new(rows, look);
    let usual = outline(match (borders.all, rows.first()) {
        (Some(_), Some(row)) => borders.of(row, None),
        _ => OUTLINE,
    });
    let mut result = String::from("[Script Info]\nTitle: Japanese Video Subtitle OCR Studio\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\nWrapStyle: 0\nScaledBorderAndShadow: yes\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n");
    for (name, left, right) in [("Single", 60, 60), ("Left", 60, 1020), ("Right", 1020, 60)] {
        writeln!(result, "Style: {name},{},{size},&H00FFFFFF,&H00FFFFFF,&H00000000,&H80000000,{bold},0,0,0,100,100,0,0,1,{usual},1,2,{left},{right},80,1", font.family)?;
    }
    if look.embed {
        result.extend(font.embedded());
    }
    result.push_str("\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
    let mut sorted: Vec<_> = rows.iter().collect();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.lane.cmp(&b.lane)));
    for row in sorted {
        let start = (row.start * 100.).round() as u64;
        let end = ((row.end * 100.).round() as u64).max(start.saturating_add(1));
        let (style, x) = match row.lane {
            SubtitleLane::Single => ("Single", 960),
            SubtitleLane::Left => ("Left", 480),
            SubtitleLane::Right => ("Right", 1440),
        };
        let colors = row.colors.map(tags).unwrap_or_default();
        // With one width for all, or without any colours, the styles above say it all.
        let border = match (borders.all, borders.usual) {
            (None, Some(_)) => format!("\\bord{}", outline(borders.of(row, None))),
            _ => String::new(),
        };
        writeln!(
            result,
            "Dialogue: 0,{},{},{style},,0,0,0,,{{\\an2\\pos({x},1000){colors}{border}}}{}",
            timestamp(start),
            timestamp(end),
            colored(row, |accent| outline(borders.of(row, accent)))
        )?;
    }
    Ok(result)
}
