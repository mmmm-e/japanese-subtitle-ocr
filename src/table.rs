//! Where the rows and columns of the results table are. A long video has thousands of rows, so
//! only those in view are drawn. The heights of the others are remembered, or guessed at first.
use eframe::egui::{self, vec2, Rect, TextStyle, Ui, UiBuilder};
use japanese_subtitle_ocr::Segment;
use std::{collections::BTreeSet, ops::Range};

const COLUMNS: usize = 10;
/// Start and end of a subtitle.
const TIMES: Range<usize> = 2..4;
/// The column that gets the width the others leave.
const TEXT: usize = 4;
const GAP: egui::Vec2 = vec2(12., 8.);
/// Narrowest and widest field for the text of a subtitle.
pub const TEXT_WIDTH: (f32, f32) = (200., 330.);
pub const TEXT_HEIGHT: f32 = 38.;
/// Rows drawn beyond both ends of the view, so that their heights are known before they show.
const MARGIN: usize = 2;

#[derive(Default)]
pub struct Table {
    /// Another one for every exchange of rows, so that fields do not take over what was typed
    /// into the row that had their place before.
    version: u64,
    widths: [f32; COLUMNS],
    text_width: f32,
    header: f32,
    heights: Vec<Height>,
    /// The row that was last clicked or typed in. It is drawn even out of view, as fields and
    /// menus that are not drawn lose the keyboard.
    active: Option<usize>,
    /// The first row in view, and how far its top is above the view. Less than nothing while
    /// the names of the columns show. None before the table was drawn.
    anchor: Option<(usize, f32)>,
}
#[derive(Clone, Copy)]
struct Height {
    value: f32,
    measured: bool,
}
impl Table {
    /// The rows are others than before.
    pub fn changed(&mut self) {
        self.version += 1;
        self.heights.clear();
        self.active = None;
    }
    /// There are no rows; the next ones start afresh.
    pub fn reset(&mut self) {
        *self = Self {
            version: self.version,
            ..Self::default()
        };
    }
    pub fn text_width(&self) -> f32 {
        self.text_width
    }
    fn width(&self) -> f32 {
        self.widths.iter().sum::<f32>() + GAP.x * (COLUMNS - 1) as f32
    }
    /// The top of every row, and of the one that would follow.
    fn tops(&self) -> Vec<f32> {
        let mut at = self.header + GAP.y;
        let mut tops = vec![at];
        tops.extend(self.heights.iter().map(|h| {
            at += h.value + GAP.y;
            at
        }));
        tops
    }
    /// Fits the text to the window, so that the last column stays in view. Returns where to
    /// scroll to if that moves the rows in view.
    pub fn prepare(&mut self, ui: &Ui, rows: &[Segment]) -> Option<f32> {
        for width in &mut self.widths {
            *width = width.max(ui.spacing().interact_size.x);
        }
        let others = self.width() - self.widths[TEXT];
        let room = ui.available_width() - ui.spacing().scroll.bar_width;
        let text_width = (room - others).clamp(TEXT_WIDTH.0, TEXT_WIDTH.1).round();
        if text_width == self.text_width && self.heights.len() == rows.len() {
            return None;
        }
        self.text_width = text_width;
        self.widths[TEXT] = text_width;
        self.header = ui.text_style_height(&TextStyle::Body);
        // The longest time is known without drawing it, so the columns keep still.
        let latest = rows.iter().map(|r| r.start.max(r.end)).fold(0., f64::max);
        let font = ui.style().drag_value_text_style.resolve(ui.style());
        let color = ui.visuals().text_color();
        let time = ui.fonts(|f| f.layout_no_wrap(format!("{latest:.2}"), font, color));
        let time = time.size().x + 2. * ui.spacing().button_padding.x;
        for width in &mut self.widths[TIMES] {
            *width = width.max(time.ceil());
        }
        self.heights = guess(ui, rows, text_width);
        let Some((first, above)) = self.anchor else {
            return Some(0.);
        };
        let first = first.min(rows.len().saturating_sub(1));
        Some((self.tops()[first] + above).max(0.))
    }
    /// The rows to draw for a part of the table.
    fn shown(&self, tops: &[f32], view: Range<f32>) -> (usize, BTreeSet<usize>) {
        let count = self.heights.len();
        let first = tops[..count].partition_point(|t| *t <= view.start);
        let first = first.saturating_sub(1);
        let end = tops[..count].partition_point(|t| *t < view.end);
        let near =
            |rows: Range<usize>| rows.start.saturating_sub(MARGIN)..(rows.end + MARGIN).min(count);
        let active = self.active.map(|i| near(i..i + 1));
        let rows = near(first..end).chain(active.into_iter().flatten());
        (first, rows.collect())
    }
    /// Draws the rows in view, a part of the table. Returns how much further to scroll to keep
    /// them in place, because rows above them turned out to have another height.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        view: Rect,
        names: [&str; COLUMNS],
        mut add: impl FnMut(&mut Row, usize),
    ) -> f32 {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        let origin = ui.max_rect().min;
        let tops = self.tops();
        let (first, rows) = self.shown(&tops, view.min.y..view.max.y);
        self.anchor = Some((first, view.min.y - tops[first]));
        let before = self.widths;
        let area = Rect::from_min_size(origin, vec2(self.width(), self.header));
        let mut header = Row::new(ui, &mut self.widths, "names", area);
        for name in names {
            header.cell(|ui| ui.strong(name));
        }
        drop(header);
        let (pressed, held) = ui.input(|i| (i.pointer.any_pressed(), i.pointer.any_down()));
        let mut areas = Vec::new();
        let (mut next, mut further, mut settled) = (0, 0., true);
        for index in rows {
            // Fields are numbered by their row, not by how many are drawn before them. A field
            // in use would otherwise become that of another row by scrolling.
            ui.skip_ahead_auto_ids(index - next);
            next = index + 1;
            let old = self.heights[index];
            let at = origin + vec2(0., tops[index]);
            let area = Rect::from_min_size(at, vec2(self.width(), old.value));
            if index % 2 == 0 {
                let band = area.expand2(vec2(2., GAP.y / 2.));
                let color = ui.visuals().faint_bg_color;
                ui.painter().rect_filled(band, 2., color);
            }
            let id = (self.version, index);
            let mut row = Row::new(ui, &mut self.widths, id, area);
            add(&mut row, index);
            let value = row.tallest.ceil();
            drop(row);
            if pressed && ui.rect_contains_pointer(area) {
                self.active = Some(index);
            }
            areas.push((index, area));
            if value != old.value {
                settled = false;
                if !old.measured && tops[index] < view.min.y {
                    further += value - old.value;
                }
            }
            self.heights[index] = Height {
                value,
                measured: true,
            };
        }
        // Only now is the place of the field known for this frame. While a button is held, the
        // keyboard may still be with the row that is being left.
        let focus = ui.memory(|m| m.focused()).filter(|_| !held);
        let focus = focus.and_then(|id| ui.ctx().read_response(id));
        if let Some(field) = focus.filter(|r| r.layer_id == ui.layer_id()) {
            let has = |(_, area): &&(usize, Rect)| area.contains(field.rect.center());
            self.active = areas.iter().find(has).map(|a| a.0).or(self.active);
        }
        let bottom = self.tops()[self.heights.len()] - GAP.y;
        ui.expand_to_include_rect(Rect::from_min_size(origin, vec2(self.width(), bottom)));
        if self.widths != before {
            ui.ctx().request_discard("the table has wider columns");
        } else if !settled {
            ui.ctx().request_repaint();
        }
        further
    }
}
/// Heights close to what the rows will have, without the work of laying out their text.
fn guess(ui: &Ui, rows: &[Segment], text_width: f32) -> Vec<Height> {
    let font = TextStyle::Body.resolve(ui.style());
    let line = ui.text_style_height(&TextStyle::Body);
    // Buttons and notes below the text.
    let note = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
    // Around the letters in a field.
    let margin = vec2(8., 4.);
    ui.fonts(|fonts| {
        let [kana, hangul] = ['あ', '가'].map(|c| fonts.glyph_width(&font, c));
        let width = |c: char| match c {
            '가'..='힣' => hangul,
            '\u{2e80}'.. => kana,
            c => fonts.glyph_width(&font, c),
        };
        let height = |row: &Segment| {
            let lines = row.text.split('\n').map(|l| {
                let length: f32 = l.chars().map(width).sum();
                (length / (text_width - margin.x)).ceil().max(1.)
            });
            let text = lines.sum::<f32>().max(2.) * line + margin.y;
            let notes = row.accents.len()
                + row.doubt.is_some() as usize
                + row.variants.iter().any(|v| v.text != row.text) as usize;
            Height {
                value: text.max(TEXT_HEIGHT) + notes as f32 * note,
                measured: false,
            }
        };
        rows.iter().map(height).collect()
    })
}
/// A row that is being drawn, cell by cell.
pub struct Row<'a> {
    ui: Ui,
    widths: &'a mut [f32; COLUMNS],
    column: usize,
    height: f32,
    tallest: f32,
}
impl<'a> Row<'a> {
    fn new(
        ui: &mut Ui,
        widths: &'a mut [f32; COLUMNS],
        id: impl std::hash::Hash,
        area: Rect,
    ) -> Self {
        Self {
            ui: ui.new_child(UiBuilder::new().id_salt(id).max_rect(area)),
            widths,
            column: 0,
            height: area.height(),
            tallest: 0.,
        }
    }
    /// Fills the next column. It gets wider if this does not fit.
    pub fn cell<R>(&mut self, add: impl FnOnce(&mut Ui) -> R) -> R {
        let column = self.column;
        self.column += 1;
        let left = self.widths[..column].iter().sum::<f32>() + GAP.x * column as f32;
        let at = self.ui.max_rect().min + vec2(left, 0.);
        let area = Rect::from_min_size(at, vec2(self.widths[column], self.height));
        let text = column == TEXT;
        let layout = if text {
            egui::Layout::top_down(egui::Align::Min)
        } else {
            egui::Layout::left_to_right(egui::Align::Center)
        };
        let builder = UiBuilder::new().id_salt(column).max_rect(area);
        let mut cell = self.ui.new_child(builder.layout(layout));
        if text {
            cell.style_mut().wrap_mode = None;
        }
        let result = add(&mut cell);
        let size = cell.min_size();
        self.widths[column] = self.widths[column].max(size.x.ceil());
        self.tallest = self.tallest.max(size.y);
        result
    }
}
