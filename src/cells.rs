//! The parts of a row in the table of subtitles.
use super::egui;
use japanese_subtitle_ocr::{
    color::{self, TextColors},
    *,
};

/// The name of a model in the narrow column of the table.
pub(super) fn short_model(id: &str) -> &str {
    match id {
        MODEL => "Manga OCR",
        PADDLE_MODEL => "Paddle 1.6",
        PADDLE_MANGA_MODEL => "Paddle 만화",
        HAYAI_MODEL => "Hayai OCR",
        other => other.rsplit('/').next().unwrap_or(other),
    }
}
/// A time in seconds, shown shorter than it is kept.
pub(super) fn time_cell(ui: &mut egui::Ui, time: &mut f64) {
    let exact = *time;
    ui.add(
        egui::DragValue::new(time)
            .speed(0.01)
            .range(0.0..=864000.)
            // A third decimal while Shift makes dragging slower.
            .custom_formatter(|t, decimals| format!("{t:.*}", (*decimals.start()).clamp(2, 3)))
            // Tab reads the text back on the way out, which must not round an untouched time.
            .custom_parser(move |text| {
                let text = text.trim();
                let untouched = (2..=3).any(|n| format!("{exact:.n$}") == text);
                untouched.then_some(exact).or_else(|| text.parse().ok())
            }),
    )
    .on_hover_text(format!(
        "{}\n좌우로 끌거나 눌러서 바꿉니다.",
        timestamp(exact)
    ));
}
/// The outline widths of subtitles that do not have their own.
#[derive(Clone, Copy)]
pub(super) struct Widths {
    pub(super) usual: u16,
    /// Counts for all subtitles, so that none can have its own.
    pub(super) all: Option<u16>,
}
/// Buttons for the letters and the outline, and the outline width. Returns whether one changed.
fn style_edit(ui: &mut egui::Ui, colors: &mut TextColors, widths: Widths) -> bool {
    let letter = ui
        .color_edit_button_srgb(&mut colors.fill)
        .on_hover_text("글자색. 눌러서 바꿉니다.");
    let outline = ui
        .color_edit_button_srgb(&mut colors.outline)
        .on_hover_text("테두리색. 눌러서 바꿉니다.");
    let shown = widths.all.or(colors.width).unwrap_or(widths.usual);
    let mut percent = shown as f32 / 10.;
    // A width that was read from the picture must not change by being shown.
    let range = percent.min(1.)..=percent.max(40.);
    let width = ui
        .add_enabled(
            widths.all.is_none(),
            egui::DragValue::new(&mut percent)
                .speed(0.1)
                .range(range)
                .max_decimals(1)
                .suffix("%"),
        )
        .on_hover_text("테두리 굵기(글자 높이에 대한 비율). 좌우로 끌거나 눌러서 바꿉니다.")
        .on_disabled_hover_text("모든 자막에 같은 굵기를 쓰고 있습니다. 자막마다 정하려면 저장 형식을 ASS로 고르고 ‘테두리’를 ‘원본대로’로 바꾸세요.");
    if width.changed() {
        colors.width = Some((percent * 10.).round() as u16);
    }
    letter.changed() || outline.changed() || width.changed()
}
/// What to do with the emphasised words of a row.
pub(super) enum AccentEdit {
    Recolor(TextColors, TextColors),
    Remove(usize),
    Add(std::ops::Range<usize>),
}
/// Lists the emphasised words of a row below its text.
pub(super) fn accent_cell(
    ui: &mut egui::Ui,
    row: &Segment,
    selection: Option<std::ops::Range<usize>>,
    widths: Widths,
) -> Option<AccentEdit> {
    if row.accents.is_empty() && selection.is_none() {
        return None;
    }
    let mut result = None;
    ui.vertical(|ui| {
        ui.spacing_mut().interact_size.x = 20.;
        ui.spacing_mut().item_spacing.x = 4.;
        for (index, accent) in row.accents.iter().enumerate() {
            ui.push_id(index, |ui| {
                ui.horizontal(|ui| {
                    let mut colors = accent.colors;
                    let own = row.colors.and_then(|c| c.width);
                    let usual = own.unwrap_or(widths.usual);
                    if style_edit(ui, &mut colors, Widths { usual, ..widths }) {
                        result = Some(AccentEdit::Recolor(accent.colors, colors));
                    }
                    if row.text.contains(&accent.text) {
                        ui.small(&accent.text);
                    } else {
                        ui.small(
                            egui::RichText::new(format!("{} (문구에 없음)", accent.text))
                                .color(ui.visuals().warn_fg_color),
                        )
                        .on_hover_text("문구가 바뀌어 저장할 때 이 색을 넣지 않습니다. 위 칸에서 글자를 드래그해 고른 뒤 ‘고른 글자 강조’를 누르세요.");
                    }
                    if ui
                        .small_button("×")
                        .on_hover_text("이 강조색 지우기")
                        .clicked()
                    {
                        result = Some(AccentEdit::Remove(index));
                    }
                });
            });
        }
        let marked = color::spans(&row.text, &row.accents);
        let marked = |r: &std::ops::Range<usize>| marked.iter().any(|m| m.0 == *r && m.1.is_some());
        if let Some(range) = selection.filter(|r| !marked(r)) {
            if ui
                .small_button("고른 글자 강조")
                .on_hover_text("드래그해 고른 글자에 다른 색을 넣습니다.")
                .clicked()
            {
                result = Some(AccentEdit::Add(range));
            }
        }
    });
    result
}
/// Byte range selected in a text box, without surrounding spaces and within one line.
pub(super) fn selected_words(
    ui: &egui::Ui,
    id: egui::Id,
    text: &str,
) -> Option<std::ops::Range<usize>> {
    let range = egui::TextEdit::load_state(ui.ctx(), id)?
        .cursor
        .char_range()?;
    let (a, b) = (range.primary.index, range.secondary.index);
    let byte = |n: usize| text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
    let (start, end) = (byte(a.min(b)), byte(a.max(b)));
    let line = text[start..end].trim_start();
    let start = end - line.len();
    let line = line.lines().next()?.trim_end();
    (!line.is_empty()).then(|| start..start + line.len())
}
/// Shows both colours of a row and returns them when edited.
pub(super) fn color_cell(
    ui: &mut egui::Ui,
    colors: Option<TextColors>,
    widths: Widths,
) -> Option<Option<TextColors>> {
    let mut edited = colors.unwrap_or_default();
    let mut result = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().interact_size.x = 26.;
        ui.spacing_mut().item_spacing.x = 4.;
        if style_edit(ui, &mut edited, widths) {
            result = Some(Some(edited));
        }
        if colors.is_none() {
            ui.weak("기본")
                .on_hover_text("색을 찾지 못해 흰 글자와 검은 테두리로 저장합니다.");
        } else if ui
            .small_button("기본")
            .on_hover_text("흰 글자와 검은 테두리로 되돌립니다.")
            .clicked()
        {
            result = Some(None);
        }
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2, Event as Input, PointerButton, Pos2};
    /// Runs one frame with a text box and its accent list, like a cell of the table.
    fn frame(
        ctx: &egui::Context,
        row: &mut Segment,
        events: Vec<Input>,
    ) -> (egui::Rect, Option<AccentEdit>) {
        let mut out = None;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(600., 300.))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let text = ui.add(egui::TextEdit::multiline(&mut row.text).desired_width(350.));
                let picked = selected_words(ui, text.id, &row.text);
                out = Some((
                    text.rect,
                    accent_cell(
                        ui,
                        row,
                        picked,
                        Widths {
                            usual: 100,
                            all: None,
                        },
                    ),
                ));
            });
        });
        out.unwrap()
    }
    fn button(pos: Pos2, pressed: bool) -> Input {
        Input::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }
    }
    #[test]
    fn dragged_words_become_an_accent() {
        let mut row: Segment = serde_json::from_value(serde_json::json!({
            "start": 0., "end": 1., "text": "abc def\nghi", "model": "m", "revision": "r",
            "review": false, "frame": "f", "crop": "c", "elapsed_ms": 0., "confidence": null,
            "observations": 1
        }))
        .unwrap();
        let ctx = egui::Context::default();
        let (rect, none) = frame(&ctx, &mut row, vec![]);
        assert!(none.is_none());
        // From the start of the first line to its far end.
        let (from, to) = (
            rect.min + vec2(1., 10.),
            pos2(rect.right() - 5., rect.top() + 10.),
        );
        frame(&ctx, &mut row, vec![Input::PointerMoved(from)]);
        frame(&ctx, &mut row, vec![button(from, true)]);
        frame(&ctx, &mut row, vec![Input::PointerMoved(to)]);
        frame(&ctx, &mut row, vec![button(to, false)]);
        // Clicking the button takes the focus from the text box but keeps what was picked.
        let at = pos2(rect.left() + 20., rect.bottom() + 12.);
        frame(&ctx, &mut row, vec![Input::PointerMoved(at)]);
        frame(&ctx, &mut row, vec![button(at, true)]);
        let (_, edit) = frame(&ctx, &mut row, vec![button(at, false)]);
        let Some(AccentEdit::Add(range)) = edit else {
            panic!("the button did not react");
        };
        assert_eq!(&row.text[range], "abc def");
    }
}
