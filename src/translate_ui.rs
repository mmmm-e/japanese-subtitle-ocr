use super::{egui, Studio};
use japanese_subtitle_ocr::{
    translate::{self, Mapping},
    Segment, SubtitleLane,
};

pub struct TranslateUi {
    pub open: bool,
    pub numbered: bool,
    /// Marks emphasised words so that their translation keeps the colour.
    pub marked: bool,
    pub input: String,
    /// The table as it was copied. Rows may be deleted or merged before the paste.
    pub copied: Option<Vec<Segment>>,
}
impl Default for TranslateUi {
    fn default() -> Self {
        Self {
            open: false,
            numbered: false,
            marked: true,
            input: String::new(),
            copied: None,
        }
    }
}
impl Studio {
    fn mapped_translation(&self) -> anyhow::Result<Mapping> {
        let copied = self.translate.copied.as_ref().unwrap_or(&self.rows);
        translate::map_copied(copied, &self.rows, &self.translate.input)
    }
    pub(super) fn translate_window(&mut self, ctx: &egui::Context) {
        let mut open = self.translate.open;
        egui::Window::new("번역문 한 번에 넣기")
            .open(&mut open)
            .default_size([680., 560.])
            .show(ctx, |ui| self.translate_body(ui));
        self.translate.open &= open;
    }
    fn translate_body(&mut self, ui: &mut egui::Ui) {
        ui.strong("1. 자막 글자만 복사");
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.busy && !self.rows.is_empty(),
                    egui::Button::new("자막만 전체 복사"),
                )
                .clicked()
            {
                let text = translate::export_text(
                    &self.rows,
                    self.translate.numbered,
                    self.translate.marked,
                );
                self.status = format!(
                    "자막 {}줄을 복사했습니다. 번역한 뒤 줄 순서를 유지해 붙여넣으세요.",
                    text.lines().count()
                );
                ui.ctx().copy_text(text);
                self.translate.copied = Some(self.rows.clone());
            }
            ui.checkbox(&mut self.translate.numbered, "번호 붙이기")
                .on_hover_text("[1] 형태의 번호로 짝을 맞춥니다. 번역기가 줄을 합치거나 빼먹어도 찾아낼 수 있고, 일부만 나누어 번역해 넣을 수도 있습니다.");
            if self.rows.iter().any(|r| !r.accents.is_empty()) {
                ui.checkbox(&mut self.translate.marked, "강조색 표시 넣기")
                    .on_hover_text("색이 다른 단어를 <c1>단어</c1>로 감쌉니다. 번역문에 이 표시를 남겨 두면 번역된 단어에 같은 색이 들어가고 표시는 지워집니다.");
            }
        });
        ui.small("시간·위치 없이 한 자막이 한 줄로 복사됩니다. 자막 안의 줄바꿈은 \\N으로 표시되며 번역문에 남겨 두면 다시 줄바꿈이 됩니다.");
        ui.add_space(8.);
        ui.strong("2. 번역문 붙여넣기");
        egui::ScrollArea::vertical()
            .id_salt("translate-input")
            .max_height(180.)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.translate.input)
                        .hint_text("번역한 줄을 여기에 붙여넣으세요.")
                        .desired_width(f32::INFINITY)
                        .desired_rows(8),
                );
            });
        if self.translate.input.trim().is_empty() {
            return;
        }
        ui.add_space(8.);
        ui.strong("3. 확인하고 적용");
        let Mapping { rows: mapped, gone } = match self.mapped_translation() {
            Ok(mapped) => mapped,
            Err(e) => {
                ui.colored_label(ui.visuals().error_fg_color, e.to_string());
                return;
            }
        };
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.busy && !mapped.is_empty(),
                    self.theme
                        .primary(format!("{}개 자막에 적용", mapped.len())),
                )
                .clicked()
            {
                self.apply_translation(&mapped);
            }
            ui.label(format!(
                "전체 {}개 중 {}개와 짝이 맞았습니다. 나머지는 그대로 둡니다.",
                self.rows.len(),
                mapped.len()
            ));
        });
        if gone > 0 {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!("복사한 뒤 지우거나 합친 자막의 번역 {gone}줄은 넣지 않습니다."),
            );
        }
        egui::ScrollArea::vertical()
            .id_salt("translate-preview")
            .auto_shrink([false, false])
            .show_rows(ui, 20., mapped.len(), |ui, range| {
                for (index, text) in &mapped[range] {
                    // Undo or a new result can shrink the table while this list is drawn.
                    let Some(row) = self.rows.get(*index) else {
                        continue;
                    };
                    let lane = match row.lane {
                        SubtitleLane::Single => String::new(),
                        lane => format!(" {}", lane.label()),
                    };
                    let line = format!(
                        "[{}]{lane} {} → {}",
                        index + 1,
                        row.text.replace('\n', " "),
                        translate::plain(text, row).replace('\n', " ")
                    );
                    ui.add(egui::Label::new(line).truncate());
                }
            });
    }
    fn apply_translation(&mut self, mapped: &[(usize, String)]) {
        let before = self.rows.clone();
        let changed = translate::apply(&mut self.rows, mapped);
        self.history.replaced("번역 적용", before);
        self.table_changed();
        self.translate.input.clear();
        self.translate.open = false;
        self.status = format!("번역문 {changed}개를 넣었습니다. 시간과 좌우 위치는 그대로입니다. 파일로 저장하거나 ‘번역 적용 되돌리기’로 취소할 수 있습니다.");
    }
}
