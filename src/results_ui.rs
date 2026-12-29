//! The table of subtitles and what can be done with it.
use super::{
    cells::{accent_cell, color_cell, selected_words, short_model, time_cell, AccentEdit},
    egui, table, Job, Studio,
};
use japanese_subtitle_ocr::{color::TextColors, history, *};
use std::{collections::BTreeSet, sync::atomic::Ordering, thread};

impl Studio {
    /// Applies a colour edited in one row, to the whole selection if that row belongs to it.
    pub(super) fn recolor(&mut self, index: usize, colors: Option<TextColors>) {
        const WHAT: &str = "색 변경";
        let before = self.rows[index].colors;
        let rows = self.edited_with(index);
        // Dragging in the picker reports many small changes; one undo step covers them all.
        if rows.len() > 1
            && (self.history.label().as_deref() != Some(WHAT) || self.recolored != rows)
        {
            self.history.replaced(WHAT, self.rows.clone());
        }
        color::repaint(&mut self.rows, &rows, before, colors);
        self.recolored = rows;
    }
    pub(super) fn edit_accent(&mut self, index: usize, edit: AccentEdit) {
        match edit {
            AccentEdit::Recolor(before, after) => {
                const WHAT: &str = "강조색 변경";
                let rows = self.edited_with(index);
                if rows.len() > 1
                    && (self.history.label().as_deref() != Some(WHAT) || self.recolored != rows)
                {
                    self.history.replaced(WHAT, self.rows.clone());
                }
                color::repaint_accents(&mut self.rows, &rows, before, after);
                self.recolored = rows;
            }
            AccentEdit::Remove(which) => {
                self.history.replaced("강조색 지우기", self.rows.clone());
                self.rows[index].accents.remove(which);
            }
            AccentEdit::Add(range) => {
                self.history.replaced("글자 강조", self.rows.clone());
                color::emphasise(&mut self.rows[index], range);
            }
        }
    }
    /// The rows an edit in one of them applies to: the whole selection if it is part of it.
    pub(super) fn edited_with(&self, index: usize) -> Vec<usize> {
        if self.selected_rows.contains(&index) {
            self.selected_rows.iter().copied().collect()
        } else {
            vec![index]
        }
    }
    pub(super) fn table_changed(&mut self) {
        self.table.changed();
        self.recolored.clear();
    }
    pub(super) fn delete_rows(&mut self, gone: BTreeSet<usize>) {
        let count = self.history.remove(&mut self.rows, &gone);
        self.table_changed();
        // Keep the other check marks on the rows they were set for.
        self.selected_rows = self
            .selected_rows
            .difference(&gone)
            .map(|&i| i - gone.range(..i).count())
            .collect();
        self.status = format!("자막 {count}개를 지웠습니다. ‘되돌리기’로 복구할 수 있습니다.");
    }
    pub(super) fn import_results(&mut self) {
        let tx = self.tx.clone();
        self.busy = true;
        thread::spawn(move || {
            let job = rfd::FileDialog::new()
                .set_title("이 영상의 OCR 결과 JSON 선택")
                .add_filter("OCR 결과 JSON", &["json"])
                .pick_file()
                .map_or(Job::Noop, Job::Import);
            let _ = tx.send(job);
        });
    }
    pub(super) fn save_results(&mut self) {
        let tx = self.tx.clone();
        let rows = self.rows.clone();
        let font = self.font();
        let look = self.look.clone();
        let ext = ["srt", "txt", "json", "ass"][self.export_format];
        self.busy = true;
        self.cancel.store(false, Ordering::Relaxed);
        thread::spawn(move || {
            let job = if let Some(p) = rfd::FileDialog::new()
                .set_title("추출한 자막 저장")
                .add_filter(ext, &[ext])
                .set_file_name(format!("subtitles.{ext}"))
                .save_file()
            {
                Job::Export(p, rows, font, look)
            } else {
                Job::Noop
            };
            let _ = tx.send(job);
        });
    }
    pub(super) fn results_toolbar(&mut self, ui: &mut egui::Ui) {
        const FORMATS: [&str; 4] = [
            "SRT · 시간 포함 자막",
            "TXT · 글만",
            "JSON · 다시 검토할 결과",
            "ASS · 위치·색 포함",
        ];
        let idle = !self.busy;
        let any = idle && !self.rows.is_empty();
        ui.horizontal(|ui| {
            ui.heading(format!("추출 결과 {}개", self.rows.len()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(any, self.theme.primary("파일로 저장"))
                    .clicked()
                {
                    self.save_results();
                }
                egui::ComboBox::from_id_salt("format")
                    .selected_text(FORMATS[self.export_format])
                    .width(190.)
                    .show_ui(ui, |ui| {
                        for (i, label) in FORMATS.iter().enumerate() {
                            ui.selectable_value(&mut self.export_format, i, *label);
                        }
                    })
                    .response
                    .on_hover_text("좌우 위치를 유지하려면 ASS로 저장하세요. JSON에는 영역과 인식 후보가 보존됩니다. SRT/TXT는 좌우 배치를 저장하지 않습니다.");
                if ui
                    .add_enabled(
                        idle && self.video.is_some(),
                        egui::Button::new("결과 JSON 불러오기"),
                    )
                    .on_hover_text(
                        "이 앱에서 저장한 JSON 결과를 불러와 현재 영상과 함께 검토합니다.",
                    )
                    .clicked()
                {
                    self.import_results();
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            self.ai_button(ui);
            if ui
                .add_enabled(any, egui::Button::new("번역문 한 번에 넣기"))
                .on_hover_text("자막 글자만 복사해 번역한 뒤 붙여넣으면 짝이 맞는 자막에 한 번에 들어갑니다. 시간과 좌우 위치는 바뀌지 않습니다.")
                .clicked()
            {
                self.translate.open = true;
            }
            if ui
                .add_enabled(
                    idle && self.rows.len() > 1,
                    egui::Button::new("현재 결과 중복 정리"),
                )
                .on_hover_text("시간이 이어지고 문구와 자막 이미지가 일치하는 근거가 충분한 항목을 보수적으로 정리합니다.")
                .clicked()
            {
                self.pending_undo = Some(("중복 정리", self.rows.clone()));
                self.submit(Job::Merge(self.rows.clone()));
                self.status = "캐시 이미지로 연속 중복을 정리하는 중…".into();
            }
            if ui
                .add_enabled(any, egui::Button::new("자막 색 찾기"))
                .on_hover_text("저장된 자막 이미지에서 글자색과 테두리색을 읽습니다. 새로 추출할 때는 자동으로 찾으므로, 예전에 추출했거나 불러온 결과에 쓰세요. 흑백 변환을 켜고 추출한 결과에서는 찾을 수 없습니다.")
                .clicked()
            {
                self.pending_undo = Some(("색 찾기", self.rows.clone()));
                self.submit(Job::Colors(self.rows.clone()));
                self.status = "자막 이미지에서 글자색과 테두리색을 찾는 중…".into();
            }
            if ui
                .add_enabled(any, egui::Button::new("배경 의심 찾기"))
                .on_hover_text("저장된 자막 이미지에 정말 자막이 있는지 확인해, 배경 무늬를 글자로 잘못 읽은 것으로 보이는 행에 표시합니다. 지우지는 않습니다. 추출할 때마다 하려면 오른쪽 설정에서 ‘배경 오인식 찾기’를 켜세요.")
                .clicked()
            {
                self.pending_undo = Some(("배경 의심 찾기", self.rows.clone()));
                self.submit(Job::Doubts(self.rows.clone()));
                self.status = "자막 이미지에 정말 자막이 있는지 확인하는 중…".into();
            }
            ui.separator();
            let selected = self.selected_rows.len();
            ui.label(format!("선택 {selected}개"));
            let doubted = self.rows.iter().filter(|r| r.doubt.is_some()).count();
            if doubted > 0
                && ui
                    .add_enabled(
                        idle,
                        egui::Button::new(format!("의심 행 모두 선택 ({doubted})")),
                    )
                    .on_hover_text("‘배경 의심’ 표시가 있는 행을 모두 고릅니다. 진짜 자막이 섞여 있을 수 있으니 확인한 뒤 ‘선택한 행 삭제’를 누르세요.")
                    .clicked()
            {
                doubt::select(&self.rows, &mut self.selected_rows);
            }
            if ui
                .add_enabled(idle && selected > 0, egui::Button::new("같은 문구도 선택"))
                .on_hover_text("선택한 행과 글자가 똑같은 행을 모두 고릅니다. 빈 장면에서 반복해 생긴 가짜 자막을 한꺼번에 지울 때 쓰세요.")
                .clicked()
            {
                history::select_same_text(&self.rows, &mut self.selected_rows);
            }
            if ui
                .add_enabled(idle && selected > 0, egui::Button::new("같은 색도 선택"))
                .on_hover_text("선택한 행과 글자색·테두리색이 같은 행을 모두 고릅니다. 화자별로 고른 뒤 한 행의 색을 바꾸면 선택한 행이 모두 바뀝니다.")
                .clicked()
            {
                history::select_same_colors(&self.rows, &mut self.selected_rows);
            }
            if ui
                .add_enabled(idle && selected > 0, egui::Button::new("선택한 행 삭제"))
                .on_hover_text("실제로는 없는데 생긴 자막을 지웁니다. 되돌릴 수 있습니다.")
                .clicked()
            {
                self.delete_rows(self.selected_rows.clone());
            }
            if ui
                .add_enabled(idle && selected >= 2, egui::Button::new("선택한 행 합치기"))
                .on_hover_text("같은 영역의 시간상 이어지는 행을 고르세요. 좌우 자막은 서로 합치지 않습니다. 가장 자주 나온 문구를 대표로 선택하고 다른 인식 후보도 보존합니다.")
                .clicked()
            {
                self.pending_undo = Some(("행 합치기", self.rows.clone()));
                self.submit(Job::MergeSelected(
                    self.rows.clone(),
                    self.selected_rows.iter().copied().collect(),
                ));
            }
            ui.separator();
            let undo = self
                .history
                .label()
                .map_or("되돌리기".into(), |what| format!("{what} 되돌리기"));
            if ui
                .add_enabled(
                    idle && self.history.label().is_some(),
                    egui::Button::new(undo),
                )
                .on_hover_text("최근에 한 정리·합치기·번역·색·삭제부터 차례로 되돌립니다.")
                .clicked()
            {
                if let Some(what) = self.history.undo(&mut self.rows) {
                    self.selected_rows.clear();
                    self.table_changed();
                    self.status = format!("되돌렸습니다: {what}");
                }
            }
        });
    }
    pub(super) fn results_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.);
        self.results_toolbar(ui);
        if self.export_format == 3 {
            self.look_ui(ui);
        }
        if self.rows.is_empty() {
            self.table.reset();
            ui.centered_and_justified(|ui| {
                ui.label("아직 추출한 자막이 없습니다. 영상을 열고 자막 영역을 지정한 뒤 ‘영상 전체 자막 추출’을 누르세요.");
            });
            return;
        }
        if self.export_format != 3 && self.rows.iter().any(|r| r.colors.is_some()) {
            ui.small("글자색·테두리색·강조색은 ASS로 저장할 때만 들어갑니다. JSON에는 다시 불러올 수 있게 보존됩니다.");
        }
        ui.small("문구·시간은 직접 수정할 수 있습니다. 검토 필요 체크는 저장을 막지 않습니다. 모델 이름 위에 마우스를 올리면 근거 정보를 볼 수 있습니다.");
        ui.separator();
        let moved = self.table.prepare(ui, &self.rows);
        let mut area = egui::ScrollArea::both()
            .id_salt("results-scroll")
            .auto_shrink([false, false]);
        if let Some(offset) = moved {
            area = area.vertical_scroll_offset(offset);
        }
        let mut shown=area.show_viewport(ui,|ui,view|{
            ui.add_enabled_ui(!self.busy,|ui|{
                let mut inspect=None;
                let mut delete=None;
                let mut recolor=None;
                let mut accent=None;
                let widths=self.widths();
                let (good,muted)=(self.theme.good(),self.theme.muted());
                let text_width=self.table.text_width();
                let names=["선택","영역","시작(초)","종료(초)","일본어 자막 · 직접 수정","글자·테두리 색","검토 필요","모델","원본 확인",""];
                let further=self.table.show(ui,view,names,|cells,index| {
                    let row=&mut self.rows[index];
                    let mut selected=self.selected_rows.contains(&index);
                    if cells.cell(|ui|ui.checkbox(&mut selected,"")).changed(){if selected{self.selected_rows.insert(index);}else{self.selected_rows.remove(&index);}}
                    cells.cell(|ui|ui.label(row.lane.label()));
                    cells.cell(|ui|time_cell(ui,&mut row.start));
                    cells.cell(|ui|time_cell(ui,&mut row.end));
                    cells.cell(|ui| {
                        let before=row.text.clone();
                        let edited=ui.add(egui::TextEdit::multiline(&mut row.text).id_salt("text").desired_width(text_width).min_size(egui::vec2(text_width,table::TEXT_HEIGHT)).desired_rows(2));
                        if edited.changed(){temporal::preserve_edit(row,&before);}
                        if let Some(doubt)=row.doubt {
                            ui.horizontal(|ui|{
                                ui.label(egui::RichText::new("배경 의심").small().strong().color(ui.visuals().warn_fg_color)).on_hover_text(doubt.reason());
                                ui.small(doubt.label()).on_hover_text(doubt.reason());
                                if ui.small_button("자막 맞음").on_hover_text("확인했으면 눌러서 의심 표시를 지웁니다. 자막은 그대로 남습니다.").clicked(){row.doubt=None;}
                            });
                        }
                        let picked=selected_words(ui,edited.id,&row.text);
                        if let Some(edit)=accent_cell(ui,row,picked,widths){accent=Some((index,edit));}
                        let missing=ui.fonts(|fonts|row.text.chars().filter(|c|!c.is_control()&&!fonts.has_glyph(&egui::FontId::proportional(14.),*c)).take(4).map(|c|format!("U+{:04X}",c as u32)).collect::<Vec<_>>());
                        if !missing.is_empty(){ui.colored_label(ui.visuals().warn_fg_color,format!("현재 폰트로 표시할 수 없는 문자: {}",missing.join(", "))).on_hover_text("네모 표시가 OCR 오류가 아니라 폰트 문제일 수 있습니다. 원본 문자열과 코드는 보존됩니다.");}
                        if row.variants.iter().any(|v|v.text!=row.text) {
                            ui.menu_button(format!("통합된 인식 후보 {}개",row.variants.len()),|ui|{
                                ui.set_max_width(480.);
                                ui.label("원본에서 나온 후보입니다. 선택하면 대표 문구가 바뀝니다.");
                                for candidate in row.variants.clone() {
                                    let source=if candidate.edited{"수정본".into()}else{format!("{}회 관찰",candidate.observations)};
                                    if ui.selectable_label(row.text==candidate.text,format!("{source} · {}",candidate.text)).clicked(){let current=std::mem::replace(&mut row.text,candidate.text);temporal::keep_candidate(row,&current);row.edited=true;ui.close_menu();}
                                }
                            });
                        }
                    });
                    if let Some(colors)=cells.cell(|ui|color_cell(ui,row.colors,widths)){recolor=Some((index,colors));}
                    cells.cell(|ui|ui.checkbox(&mut row.review,""));
                    cells.cell(|ui|ui.colored_label(if row.start<=self.time&&self.time<row.end{good}else{muted},short_model(&row.model))
                        .on_hover_text(format!("모델: {}\n실제 커밋: {}\n최초 한 장 처리: {:.0}ms\n신뢰도: {}\n같은 자막 관찰: {}회\n잘린 이미지: {}",row.model,row.revision,row.elapsed_ms,row.confidence.map(|c|c.to_string()).unwrap_or_else(||"미제공".into()),row.observations,row.crop.display())));
                    if cells.cell(|ui|ui.button("해당 장면")).clicked(){inspect=Some(row.start);}
                    let last=cells.cell(|ui|ui.button("삭제").on_hover_text("실제로는 없는 자막일 때 이 행을 지웁니다. 되돌릴 수 있습니다."));
                    if last.clicked(){delete=Some(index);}
                });
                if let Some(t)=inspect{self.seek_to(t,false);}
                if let Some((index,colors))=recolor{self.recolor(index,colors);}
                if let Some((index,edit))=accent{self.edit_accent(index,edit);}
                if let Some(index)=delete{self.delete_rows(BTreeSet::from([index]));}
                further
            }).inner
        });
        if shown.inner != 0. {
            shown.state.offset.y += shown.inner;
            shown.state.store(ui.ctx(), shown.id);
            ui.ctx().request_repaint();
        }
    }
}
