//! The font, size and outline of subtitles in the window and in ASS files.
use super::{cells::Widths, egui, theme, Studio};
use japanese_subtitle_ocr::{
    ass, color,
    font::{self, Font, Look},
};

pub(super) fn family(font: &Font) -> egui::FontFamily {
    match font.data {
        Some(_) => egui::FontFamily::Name(font.id.into()),
        None => egui::FontFamily::Proportional,
    }
}
/// The fonts for subtitles, each followed by the usual ones for what it does not have.
pub(super) fn add_subtitle_fonts(fonts: &mut egui::FontDefinitions, own: &[&'static Font]) {
    let usual = fonts.families[&egui::FontFamily::Proportional].clone();
    for font in font::FONTS.iter().chain(own.iter().copied()) {
        let Some(data) = font.data else { continue };
        let mut data = egui::FontData::from_static(data);
        data.tweak.scale = font.scale();
        fonts.font_data.insert(font.id.into(), data.into());
        let all = std::iter::once(font.id.into()).chain(usual.iter().cloned());
        fonts.families.insert(family(font), all.collect());
    }
}
impl Studio {
    /// Font and size of an ASS file.
    pub(super) fn look_ui(&mut self, ui: &mut egui::Ui) {
        let before = self.look.clone();
        let font = self.font();
        let chosen = self.look.chosen(&self.own_fonts);
        let mut settled = true;
        ui.horizontal_wrapped(|ui| {
            ui.label("ASS 폰트");
            let automatic = "자동 · 한글이 있으면 나눔고딕";
            egui::ComboBox::from_id_salt("subtitle-font")
                .selected_text(match chosen {
                    Some(font) => font.name.into(),
                    None => format!("자동 · {}", font.name),
                })
                .width(190.)
                .height(600.)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.look.font, None, automatic);
                    ui.spacing_mut().item_spacing.y = 1.;
                    ui.spacing_mut().button_padding.y = 1.;
                    let mut group = "";
                    for font in self.own_fonts.iter().copied().chain(&font::FONTS) {
                        if font.group != group {
                            group = font.group;
                            ui.add_space(4.);
                            ui.small(group);
                        }
                        let name = egui::RichText::new(font.name)
                            .family(family(font))
                            .size(13. / font.letter());
                        ui.selectable_value(&mut self.look.font, Some(font.id.into()), name);
                    }
                })
                .response
                .on_hover_text("ASS로 저장할 때 쓰는 폰트입니다. 영상 위 미리보기에도 같은 폰트로 나옵니다.");
            ui.label("크기");
            let size = ui
                .add(
                    egui::DragValue::new(&mut self.look.size)
                        .range(Look::SIZES)
                        .speed(0.3)
                        .fixed_decimals(0),
                )
                .on_hover_text("세로 1080 화면 기준의 글자 크기입니다. 기본은 42이며, 영상 크기에 맞춰 함께 커지고 작아집니다.");
            settled = !size.dragged();
            ui.label("테두리");
            let same = self.look.border.is_some();
            egui::ComboBox::from_id_salt("subtitle-border")
                .selected_text(if same {
                    "모두 같게"
                } else {
                    "원본대로"
                })
                .width(80.)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(!same, "원본대로").clicked() {
                        self.look.border = None;
                    }
                    if ui.selectable_label(same, "모두 같게").clicked() && !same {
                        self.look.border = Some(self.widths().usual.min(*Look::BORDERS.end()));
                    }
                })
                .response
                .on_hover_text("원본대로: 화면에서 잰 굵기와 표에서 고친 굵기를 자막마다 씁니다.\n모두 같게: 숫자 하나를 모든 자막에 씁니다. 표의 굵기는 지워지지 않고 남습니다.");
            if let Some(width) = &mut self.look.border {
                let mut percent = *width as f32 / 10.;
                let edit = ui
                    .add(
                        egui::DragValue::new(&mut percent)
                            .range(0.0..=*Look::BORDERS.end() as f32 / 10.)
                            .speed(0.1)
                            .max_decimals(1)
                            .suffix("%"),
                    )
                    .on_hover_text("글자 높이에 대한 비율입니다. 크면 굵어지고 0이면 테두리가 없습니다. 좌우로 끌거나 눌러서 바꿉니다.");
                if edit.changed() {
                    *width = (percent * 10.).round() as u16;
                }
                settled &= !edit.dragged();
            }
            let megabytes = font.data.map_or(0., |d| d.len() as f32 * 4. / 3e6);
            ui.add_enabled(
                font.embeddable,
                egui::Checkbox::new(&mut self.look.embed, "폰트를 파일에 담기"),
            )
            .on_hover_text(format!("폰트가 없는 PC에서도 같은 모양으로 나옵니다. 대신 파일이 약 {megabytes:.1}MB 커집니다."))
            .on_disabled_hover_text(match font.data {
                None => "Yu Gothic은 Windows에 들어 있는 폰트라 파일에 담지 않습니다.",
                Some(_) => "만든 곳에서 다른 파일에 담지 못하게 표시한 폰트입니다. 재생할 PC에 폰트를 설치하세요.",
            });
            if ui.button("내 폰트 폴더").on_hover_text("직접 받은 TTF나 OTF 폰트를 이 폴더에 넣고 앱으로 돌아오면 목록 위쪽 ‘내 폰트’에 나옵니다. 압축 파일은 풀어서 넣으세요.").clicked() {
                if let Err(e) = self.open_font_folder() {
                    self.status = format!("폰트 폴더를 열지 못했습니다: {e}");
                }
            }
            if self.look.font.is_some() && chosen.is_none() {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "고른 폰트 파일이 없어 자동을 씁니다.",
                );
            }
            let problems: Vec<_> = self.own_files.problems().collect();
            if !problems.is_empty() {
                let lines = problems.iter().map(|(name, why)| format!("{name}: {why}"));
                ui.weak(format!("읽지 않은 파일 {}개", problems.len()))
                    .on_hover_text(lines.collect::<Vec<_>>().join("\n"));
            }
            let missing = font.missing(&self.rows, 9);
            if !missing.is_empty() {
                let more = if missing.len() > 8 { " …" } else { "" };
                let list: Vec<_> = missing.iter().take(8).map(char::to_string).collect();
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!("이 폰트에 없는 글자: {}{more}", list.join(" ")),
                )
                .on_hover_text("이 글자만 재생기가 고른 다른 폰트로 나옵니다. 모양을 맞추려면 나눔고딕을 쓰거나 글자를 바꾸세요.");
            }
        });
        self.looks_changed |= self.look != before;
        if self.looks_changed && settled {
            self.looks_changed = false;
            if let Err(e) = self.save_look() {
                self.status =
                    format!("폰트와 테두리 선택을 저장하지 못해 이번 실행에만 적용합니다: {e}");
            }
        }
    }
    pub(super) fn widths(&self) -> Widths {
        Widths {
            usual: color::usual_width(&self.rows).unwrap_or(ass::USUAL_WIDTH),
            all: self.look.border(),
        }
    }
    pub(super) fn save_look(&self) -> std::io::Result<()> {
        if self.keep_looks {
            theme::save_look(&self.look)?;
        }
        Ok(())
    }
    /// The font of the subtitles as they are now.
    pub(super) fn font(&self) -> &'static Font {
        self.look.font(&self.own_fonts, &self.rows)
    }
    /// Whether there are other fonts in the folder than before.
    pub(super) fn read_fonts(&mut self) -> bool {
        let changed =
            !self.font_folder.as_os_str().is_empty() && self.own_files.refresh(&self.font_folder);
        if changed {
            self.own_fonts = self.own_files.fonts();
        }
        changed
    }
    pub(super) fn use_fonts(&self, ctx: &egui::Context) {
        let mut fonts = self.usual_fonts.clone();
        add_subtitle_fonts(&mut fonts, &self.own_fonts);
        ctx.set_fonts(fonts);
    }
    pub(super) fn open_font_folder(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.font_folder)?;
        let program = if cfg!(windows) {
            "explorer"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let folder = std::env::current_dir()?.join(&self.font_folder);
        std::process::Command::new(program).arg(folder).spawn()?;
        Ok(())
    }
}
