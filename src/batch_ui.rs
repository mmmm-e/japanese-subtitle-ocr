use super::{egui, Job, Studio};
use japanese_subtitle_ocr::{ai, batch, model_label};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};

pub struct BatchUi {
    pub open: bool,
    pub input: String,
    pub output: String,
    pub format: batch::Format,
    pub skip_existing: bool,
    pub plan: Option<batch::Plan>,
    pub outcomes: Vec<batch::Outcome>,
    pub active: bool,
    pub stop: Arc<AtomicBool>,
    pub current: Option<usize>,
    pub phase: Option<batch::Phase>,
    pub fraction: Option<f32>,
    pub started: Option<Instant>,
    pub elapsed: f64,
    pub close_when_done: bool,
}
impl Default for BatchUi {
    fn default() -> Self {
        Self {
            open: false,
            input: String::new(),
            output: String::new(),
            format: Default::default(),
            skip_existing: true,
            plan: None,
            outcomes: vec![],
            active: false,
            stop: Arc::new(AtomicBool::new(false)),
            current: None,
            phase: None,
            fraction: None,
            started: None,
            elapsed: 0.,
            close_when_done: false,
        }
    }
}
impl BatchUi {
    pub fn request_close(&mut self) -> bool {
        if !self.active {
            return false;
        }
        self.stop.store(true, Ordering::Relaxed);
        self.close_when_done = true;
        true
    }
    pub fn invalidate(&mut self) {
        self.plan = None;
        self.outcomes.clear();
        self.current = None;
        self.phase = None;
        self.fraction = None;
    }
    pub fn ready(&mut self, plan: batch::Plan) {
        self.outcomes = vec![batch::Outcome::Pending; plan.items.len()];
        self.plan = Some(plan);
        self.current = None;
        self.phase = None;
        self.fraction = None;
    }
    pub fn complete_count(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|s| !matches!(s, batch::Outcome::Pending))
            .count()
    }
    pub fn progress(&self) -> f32 {
        if self.outcomes.is_empty() {
            0.
        } else {
            // Read, but still to be translated.
            let waits = |o: &&batch::Outcome| o.translation() == Some(&batch::Translation::Waiting);
            let half = self.outcomes.iter().filter(waits).count() as f32 / 2.;
            (self.complete_count() as f32 - half) / self.outcomes.len() as f32
        }
    }
    pub fn update(&mut self, event: batch::Event) -> Option<String> {
        match event {
            batch::Event::Started(i) => {
                self.current = Some(i);
                self.phase = None;
                self.fraction = None;
            }
            batch::Event::Progress {
                index,
                phase,
                fraction,
            } => {
                self.current = Some(index);
                self.phase = Some(phase);
                self.fraction = fraction;
            }
            batch::Event::Finished { index, outcome } => {
                if let Some(row) = self.outcomes.get_mut(index) {
                    *row = outcome;
                }
                self.current = None;
                self.phase = None;
                self.fraction = None;
            }
            batch::Event::Complete(report) => {
                self.active = false;
                self.current = None;
                self.phase = None;
                self.fraction = None;
                if let Some(start) = self.started.take() {
                    self.elapsed = start.elapsed().as_secs_f64();
                }
                let message = format!(
                    "일괄 추출 {}: 저장 {}개 / 건너뜀 {}개 / 실패 {}개 / 대기 {}개. 출력 폴더에서 자막을 확인하세요.",
                    if report.fatal_error.is_some() {
                        "모델 오류로 중단"
                    } else if report.stopped {
                        "중지 완료"
                    } else if report.cancelled {
                        "중단됨"
                    } else {
                        "완료"
                    },
                    report.saved(),
                    report.skipped(),
                    report.failed(),
                    report
                        .outcomes
                        .iter()
                        .filter(|s| matches!(s, batch::Outcome::Pending))
                        .count()
                );
                let message = match report.translations() {
                    (0, 0, 0) => message,
                    (saved, failed, waiting) => format!(
                        "{message}\n번역: 저장 {saved}개 / 실패 {failed}개 / 대기 {waiting}개."
                    ),
                };
                self.outcomes = report.outcomes;
                return Some(if let Some(error) = report.fatal_error {
                    format!("{message}\n{error}")
                } else {
                    message
                });
            }
        }
        None
    }
}
impl Studio {
    pub(super) fn batch_page(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("batch-settings")
            .default_width(380.)
            .resizable(true)
            .show(ctx, |ui| {
                ui.add_space(4.);
                ui.heading("일괄 적용할 OCR 설정");
                ui.label(&self.device_info);
                ui.small("시작할 때의 모델·FPS·전처리와 자막 영역을 모든 영상에 적용합니다.");
                egui::ScrollArea::vertical()
                    .id_salt("batch-settings-scroll")
                    .show(ui, |ui| self.settings_ui(ui));
            });
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("폴더 일괄 자막 추출");
            ui.label("하위 폴더까지 찾아 영상 하나씩 인식·저장합니다. 입력 폴더 구조와 영상 이름을 출력 폴더 안에 유지합니다.");
            self.folders_ui(ui);
            ui.small("지원 확장자: MP4 / MKV / MOV / AVI / WEBM / M4V / WMV / TS / MTS / M2TS. 폴더 연결·심볼릭 링크는 순환 방지를 위해 따라가지 않습니다.");
            ui.separator();
            self.batch_area_ui(ui);
            self.start_ui(ui);
            self.progress_ui(ui);
            ui.label(&self.status);
            ui.separator();
            ui.horizontal(|ui| {
                ui.strong("영상 목록 · 입력 → 자막 저장 위치");
                ui.small("실패하거나 못 읽은 장면이 있는 행에 마우스를 올리면 원인을 확인할 수 있습니다.");
            });
            self.items_ui(ui);
        });
    }
    /// Where the videos are and where the subtitles go.
    fn folders_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(!self.busy, |ui| {
            egui::Grid::new("batch-folders")
                .num_columns(3)
                .spacing(egui::vec2(12., 8.))
                .show(ui, |ui| {
                    ui.label("영상 입력 폴더");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.batch.input)
                                .desired_width(540.)
                                .min_size(egui::vec2(430., 26.)),
                        )
                        .changed()
                    {
                        self.batch.invalidate();
                    }
                    if ui.button("입력 폴더 선택").clicked() {
                        self.submit(Job::PickBatchFolder(true));
                    }
                    ui.end_row();
                    ui.label("자막 출력 폴더");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.batch.output)
                                .desired_width(540.)
                                .min_size(egui::vec2(430., 26.)),
                        )
                        .changed()
                    {
                        self.batch.invalidate();
                    }
                    if ui.button("출력 폴더 선택").clicked() {
                        self.submit(Job::PickBatchFolder(false));
                    }
                    ui.end_row();
                });
            ui.horizontal_wrapped(|ui| {
                let old = self.batch.format;
                egui::ComboBox::from_id_salt("batch-format")
                    .selected_text(self.batch.format.label())
                    .show_ui(ui, |ui| {
                        for format in batch::Format::ALL {
                            ui.selectable_value(&mut self.batch.format, format, format.label());
                        }
                    });
                if self.batch.format != old {
                    self.batch.invalidate();
                }
                ui.checkbox(&mut self.batch.skip_existing, "이미 있는 자막은 건너뛰기")
                    .on_hover_text("중지 후 같은 폴더를 다시 실행하면 저장된 파일을 건너뜁니다. 끄면 해당 출력 자막을 교체합니다.");
                if ui
                    .add_enabled(
                        !self.batch.input.trim().is_empty()
                            && !self.batch.output.trim().is_empty(),
                        egui::Button::new("하위 영상 검색"),
                    )
                    .clicked()
                {
                    self.batch.invalidate();
                    self.submit(Job::ScanBatch(
                        PathBuf::from(self.batch.input.trim().trim_matches('"')),
                        PathBuf::from(self.batch.output.trim().trim_matches('"')),
                        self.batch.format,
                    ));
                    self.status = "하위 폴더의 영상 목록을 검색하는 중…".into();
                }
            });
        });
    }
    /// The areas used for all videos.
    fn batch_area_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.busy,
                    egui::Button::new("영상에서 공통 자막 영역 지정"),
                )
                .clicked()
            {
                self.batch.open = false;
                self.guide_open = false;
                if self.video.is_none() {
                    if let Some(item) = self.batch.plan.as_ref().and_then(|p| p.items.first()) {
                        self.submit(Job::Open(item.input.clone(), self.settings.clone()));
                    } else {
                        self.choose_open();
                    }
                }
            }
            if let Some(v) = &self.video {
                ui.label(format!(
                    "영역 기준 영상: {}",
                    v.path.file_name().unwrap_or_default().to_string_lossy()
                ));
            } else if self.presets.current().is_none() {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "먼저 기준 영상에서 자막 영역을 지정하세요.",
                );
            }
        });
        if !self.presets.all().is_empty() {
            ui.add_enabled_ui(!self.busy, |ui| {
                ui.horizontal(|ui| {
                    ui.label("저장한 영역");
                    self.preset_picker(ui);
                    ui.small("고르면 기준 영상을 열지 않아도 됩니다.");
                })
            });
        }
        for track in self.tracks() {
            ui.small(format!(
                "{} 영역: x {:.1}% / y {:.1}% / 가로 {:.1}% / 세로 {:.1}%",
                track.lane.label(),
                track.region.x * 100.,
                track.region.y * 100.,
                track.region.w * 100.,
                track.region.h * 100.
            ));
        }
        ui.small("영역은 원본 영상 대비 비율로 적용합니다. 해상도가 달라도 같은 상대 위치를 사용하며 자막 배치가 다른 영상은 따로 처리하세요.");
        if self.dual_regions && self.batch.format != batch::Format::Ass {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "좌우 배치를 유지하려면 ASS를 선택하세요.",
            );
        }
    }
    fn start_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let can_start = !self.busy
                && (self.video.is_some() || self.presets.current().is_some())
                && self
                    .batch
                    .plan
                    .as_ref()
                    .is_some_and(|p| !p.items.is_empty());
            if ui
                .add_enabled(can_start, self.theme.primary("일괄 추출 시작"))
                .clicked()
            {
                match self.ai.afterwards() {
                    Err(e) => {
                        self.status = format!(
                            "{e:#}\n번역 없이 추출하려면 ‘추출이 끝나면 바로 번역’을 끄세요."
                        )
                    }
                    Ok(translate) => self.start_batch(translate),
                }
            }
            if self.batch.active {
                if ui
                    .add_enabled(
                        !self.batch.stop.load(Ordering::Relaxed),
                        egui::Button::new("현재 영상 완료 후 중지"),
                    )
                    .clicked()
                {
                    self.batch.stop.store(true, Ordering::Relaxed);
                }
                if self.batch.stop.load(Ordering::Relaxed) {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "중지 예약됨 · 현재 영상의 자막 저장 후 다음 영상으로 넘어가지 않습니다.",
                    );
                }
            }
            ui.label(format!(
                "{} / {}FPS",
                model_label(&self.settings.model),
                self.settings.fps
            ));
        });
        if self.ai.config.auto {
            ui.small(format!(
                "추출한 자막을 {}로 번역해 ‘영상이름.ko.{}’로 함께 저장합니다.{}",
                self.ai.label(),
                self.batch.format.extension(),
                if self.ai.config.provider == ai::Provider::Local {
                    " 번역은 모든 영상을 읽은 뒤에 시작합니다."
                } else {
                    ""
                }
            ));
        }
    }
    fn start_batch(&mut self, translate: Option<Arc<ai::Client>>) {
        self.stop_playback();
        self.batch.stop.store(false, Ordering::Relaxed);
        self.batch.active = true;
        self.batch.current = None;
        self.batch.phase = None;
        self.batch.fraction = None;
        self.batch.started = Some(Instant::now());
        self.batch.elapsed = 0.;
        self.batch.close_when_done = false;
        let plan = self.batch.plan.clone().unwrap();
        self.batch.outcomes = vec![batch::Outcome::Pending; plan.items.len()];
        let request = batch::Request {
            plan,
            settings: self.settings.clone(),
            tracks: self.tracks(),
            skip_existing: self.batch.skip_existing,
            translate,
        };
        self.submit(Job::Batch(Box::new(request), self.batch.stop.clone()));
        self.progress = 0.;
    }
    fn progress_ui(&self, ui: &mut egui::Ui) {
        let total = self.batch.outcomes.len();
        let completed = self.batch.complete_count();
        let saved = self
            .batch
            .outcomes
            .iter()
            .filter(|s| matches!(s, batch::Outcome::Saved { .. }))
            .count();
        let skipped = self
            .batch
            .outcomes
            .iter()
            .filter(|s| matches!(s, batch::Outcome::Skipped))
            .count();
        let failed = self
            .batch
            .outcomes
            .iter()
            .filter(|s| matches!(s, batch::Outcome::Failed { .. }))
            .count();
        ui.add(egui::ProgressBar::new(self.batch.progress()).text(format!(
            "전체 {completed} / {total}개 처리 · 저장 {saved} / 건너뜀 {skipped} / 실패 {failed}"
        )));
        if let Some(index) = self.batch.current {
            let name = self
                .batch
                .plan
                .as_ref()
                .and_then(|p| p.items.get(index))
                .map(|i| i.input.display().to_string())
                .unwrap_or_default();
            ui.label(format!("현재 {} / {total}: {name}", index + 1));
            let phase = self.batch.phase.map_or("준비", |p| p.label());
            if let Some(p) = self.batch.fraction {
                ui.add(egui::ProgressBar::new(p).text(format!("{phase} {:.0}%", p * 100.)));
            } else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(phase);
                });
            }
        }
        let elapsed = self
            .batch
            .started
            .map_or(self.batch.elapsed, |start| start.elapsed().as_secs_f64());
        ui.small(format!(
            "경과 {}분 {:02}초 · 전체 진행률은 처리한 영상 개수 기준입니다.",
            elapsed as u64 / 60,
            elapsed as u64 % 60
        ));
    }
    fn items_ui(&self, ui: &mut egui::Ui) {
        if let Some(plan) = &self.batch.plan {
            if plan.items.is_empty() {
                ui.label("지원하는 영상이 없습니다. 입력 폴더와 확장자를 확인하세요.");
            }
            egui::ScrollArea::both()
                .id_salt("batch-items")
                .auto_shrink([false, false])
                .show_rows(ui, 30., plan.items.len(), |ui, range| {
                    for index in range {
                        self.item_ui(ui, plan, index);
                    }
                });
        }
    }
    /// One video of the list and how it went.
    fn item_ui(&self, ui: &mut egui::Ui, plan: &batch::Plan, index: usize) {
        let item = &plan.items[index];
        let state = &self.batch.outcomes[index];
        ui.horizontal(|ui| {
            ui.label(format!("{}", index + 1));
            let input = item
                .input
                .strip_prefix(&plan.input_root)
                .unwrap_or(&item.input);
            let output = item
                .output
                .strip_prefix(&plan.output_root)
                .unwrap_or(&item.output);
            ui.add_sized(
                [240., 24.],
                egui::Label::new(input.display().to_string()).truncate(),
            )
            .on_hover_text(item.input.display().to_string());
            ui.label("→");
            ui.add_sized(
                [240., 24.],
                egui::Label::new(output.display().to_string()).truncate(),
            )
            .on_hover_text(item.output.display().to_string());
            let text = if self.batch.current == Some(index) {
                "처리 중".into()
            } else {
                state.label()
            };
            let label = ui.colored_label(
                match state {
                    batch::Outcome::Failed { .. } => ui.visuals().error_fg_color,
                    batch::Outcome::Saved {
                        skipped,
                        translation,
                        ..
                    } if !skipped.is_empty()
                        || matches!(translation, Some(batch::Translation::Failed { .. })) =>
                    {
                        ui.visuals().warn_fg_color
                    }
                    batch::Outcome::Pending => self.theme.muted(),
                    _ => self.theme.good(),
                },
                text,
            );
            if let Some(detail) = state.detail() {
                label.on_hover_text(detail);
            }
        });
    }
    pub(super) fn batch_event(&mut self, event: batch::Event) {
        if let Some(message) = self.batch.update(event) {
            self.status = message;
        }
        self.progress = self.batch.progress();
    }
    pub(super) fn set_batch_folder(&mut self, input: bool, path: Option<PathBuf>) {
        if let Some(path) = path {
            if input {
                self.batch.input = path.display().to_string();
            } else {
                self.batch.output = path.display().to_string();
            }
            self.batch.invalidate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn close_reserves_a_graceful_stop_without_marking_current_video_done() {
        let mut ui = BatchUi {
            active: true,
            outcomes: vec![batch::Outcome::Pending, batch::Outcome::Pending],
            ..Default::default()
        };
        ui.update(batch::Event::Started(0));
        assert!(ui.request_close());
        assert!(ui.active);
        assert_eq!(ui.current, Some(0));
        assert_eq!(ui.complete_count(), 0);
        assert!(ui.stop.load(Ordering::Relaxed));
        assert!(ui.close_when_done);
        ui.update(batch::Event::Finished {
            index: 0,
            outcome: batch::Outcome::Saved {
                segments: 1,
                seconds: 1.,
                skipped: vec![],
                doubts: vec![],
                translation: None,
            },
        });
        assert_eq!(ui.complete_count(), 1);
        assert_eq!(ui.progress(), 0.5);
        // Half done while it still waits for its translation.
        if let batch::Outcome::Saved { translation, .. } = &mut ui.outcomes[0] {
            *translation = Some(batch::Translation::Waiting);
        }
        assert_eq!(ui.progress(), 0.25);
        assert!(ui.active, "wait for queue completion before closing");
    }
}
