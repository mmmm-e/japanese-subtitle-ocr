//! The right side of the window: subtitle areas, extraction, and all settings.
use super::{egui, theme, Job, Studio};
use japanese_subtitle_ocr::{
    guide::{self, Topic},
    regions, *,
};

impl Studio {
    pub(super) fn set_dual(&mut self, enabled: bool) {
        // Only ASS keeps the sides. Whoever picks another format afterwards means it.
        if enabled && !self.dual_regions {
            self.export_format = 3;
        }
        self.dual_regions = enabled;
        self.selected_region = 0;
        let tracks = RegionTrack::split();
        self.region = if enabled {
            tracks[0].region
        } else {
            Region::default()
        };
        self.other_region = tracks[1].region;
        self.drag = None;
    }
    /// The areas a video starts with: the stored ones in use, or the usual place.
    pub(super) fn start_regions(&mut self) {
        let Some(preset) = self.presets.current().cloned() else {
            self.set_dual(self.dual_regions);
            return;
        };
        self.set_dual(preset.tracks.len() == 2);
        self.region = preset.tracks[0].region;
        if let Some(right) = preset.tracks.get(1) {
            self.other_region = right.region;
        }
        self.preset_name = preset.name;
    }
    pub(super) fn save_presets(&mut self, done: String) {
        self.status = match self.presets.save(regions::FILE.as_ref()) {
            Ok(()) => done,
            Err(e) => {
                format!("영역을 파일로 저장하지 못했습니다. 이번 실행에서만 쓸 수 있습니다: {e}")
            }
        };
    }
    /// The list of stored areas. Picking one uses it for this and every following video.
    pub(super) fn preset_picker(&mut self, ui: &mut egui::Ui) {
        let tracks = self.tracks();
        let current = self.presets.current();
        let shown = match current {
            None => "없음".to_string(),
            Some(p) if p.matches(&tracks) => p.name.clone(),
            Some(p) => format!("{} (바뀜)", p.name),
        };
        let mut picked: Option<Option<String>> = None;
        egui::ComboBox::from_id_salt("region-presets")
            .selected_text(shown)
            .width(190.)
            .truncate()
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(current.is_none(), "없음 · 기본 위치")
                    .clicked()
                {
                    picked = Some(None);
                }
                for p in self.presets.all() {
                    let kind = if p.tracks.len() == 2 {
                        " · 좌우"
                    } else {
                        ""
                    };
                    let used = current.is_some_and(|c| c.name == p.name);
                    if ui
                        .selectable_label(used, format!("{}{kind}", p.name))
                        .clicked()
                    {
                        picked = Some(Some(p.name.clone()));
                    }
                }
            })
            .response
            .on_hover_text("고른 영역은 다른 영상을 열거나 프로그램을 다시 켜도 그대로 적용됩니다. ‘바뀜’이면 저장한 뒤에 영역을 움직인 것이며, 다시 고르면 저장한 위치로 돌아갑니다.");
        if let Some(name) = picked {
            self.presets.select(name.as_deref());
            self.preset_name.clear();
            self.start_regions();
            self.save_presets(match name {
                Some(name) => {
                    format!("저장한 영역 ‘{name}’을 적용했습니다. 앞으로 여는 영상에도 적용됩니다.")
                }
                None => "자막 영역을 기본 위치로 되돌렸습니다.".into(),
            });
        }
    }
    pub(super) fn presets_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(!self.busy, |ui| {
            if !self.presets.all().is_empty() {
                ui.horizontal(|ui| {
                    ui.label("저장한 영역");
                    self.preset_picker(ui);
                    let Some(name) = self.presets.current().map(|p| p.name.clone()) else {
                        return;
                    };
                    if ui.button("지우기").on_hover_text("목록에서만 지웁니다. 지금 화면의 영역은 그대로이므로 바로 다시 저장할 수 있습니다.").clicked() {
                        self.presets.remove(&name);
                        self.save_presets(format!("저장한 영역 ‘{name}’을 목록에서 지웠습니다. 지금 화면의 영역은 그대로입니다."));
                        self.preset_name = name;
                    }
                });
            }
            ui.horizontal(|ui| {
                let name = ui.add(
                    egui::TextEdit::singleline(&mut self.preset_name)
                        .char_limit(40)
                        .hint_text(format!("이름 (비우면 ‘{}’)", self.presets.free_name()))
                        .desired_width(200.),
                );
                let known = self.presets.get(&self.preset_name).is_some();
                let entered = name.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let save = ui
                    .button(if known {
                        "덮어쓰기"
                    } else {
                        "영역 저장"
                    })
                    .on_hover_text("지금 지정한 자막 영역을 이 이름으로 저장합니다. 좌우 두 영역은 함께 저장됩니다.");
                if save.clicked() || entered {
                    let name = self.presets.store(&self.preset_name, self.tracks());
                    self.save_presets(format!("자막 영역을 ‘{name}’으로 저장했습니다. 앞으로 여는 영상에도 적용됩니다."));
                    self.preset_name = name;
                }
            });
        });
    }
    pub(super) fn tracks(&self) -> Vec<RegionTrack> {
        if !self.dual_regions {
            return vec![RegionTrack {
                lane: SubtitleLane::Single,
                region: self.region,
            }];
        }
        let (left, right) = if self.selected_region == 0 {
            (self.region, self.other_region)
        } else {
            (self.other_region, self.region)
        };
        vec![
            RegionTrack {
                lane: SubtitleLane::Left,
                region: left,
            },
            RegionTrack {
                lane: SubtitleLane::Right,
                region: right,
            },
        ]
    }
    pub(super) fn regions_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(!self.busy && !self.playing, |ui| {
            let mut dual = self.dual_regions;
            if ui
                .checkbox(&mut dual, "왼쪽·오른쪽 자막 따로 인식")
                .on_hover_text("켜면 두 영역을 각각 지정합니다. 영역 모드를 전환하면 기본 위치로 초기화됩니다. 자주 쓰는 위치는 아래에서 저장해 두세요.")
                .changed()
            {
                self.set_dual(dual);
            }
            if self.dual_regions {
                let mut selected = self.selected_region;
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut selected, 0, "왼쪽 영역 · 초록");
                    ui.selectable_value(&mut selected, 1, "오른쪽 영역 · 파랑");
                });
                if selected != self.selected_region {
                    std::mem::swap(&mut self.region, &mut self.other_region);
                    self.selected_region = selected;
                    self.drag = None;
                }
                ui.small("선택한 영역을 영상에서 드래그하세요. 시험 인식은 선택한 쪽만, 전체 추출은 양쪽을 처리합니다. 저장 위치: 왼쪽 아래 / 오른쪽 아래.");
            }
        });
    }
    pub(super) fn actions_ui(&mut self, ui: &mut egui::Ui) {
        theme::card(ui, "자막 추출", |ui| {
            self.regions_ui(ui);
            self.presets_ui(ui);
            ui.add_space(2.);
            ui.add_enabled_ui(!self.busy && self.video.is_some(), |ui| {
                let run = self
                    .theme
                    .primary("영상 전체 자막 추출")
                    .min_size(egui::vec2(0., 32.));
                if ui
                    .vertical_centered_justified(|ui| ui.add(run))
                    .inner
                    .on_hover_text(
                        "다시 추출하면 현재 결과 표가 바뀝니다. 편집본은 먼저 저장하세요.",
                    )
                    .on_disabled_hover_text(
                        "영상을 열면 시험 인식과 전체 추출을 사용할 수 있습니다.",
                    )
                    .clicked()
                {
                    match (self.video.clone(), self.ai.afterwards()) {
                        (Some(v), Ok(ai)) => {
                            self.rows.clear();
                            self.progress = 0.;
                            let settings = self.settings.clone();
                            self.submit(Job::Run(v, self.tracks(), settings, ai));
                        }
                        // Better now than after the whole video was read.
                        (_, Err(e)) => {
                            self.status = format!(
                                "{e:#}\n번역 없이 추출하려면 ‘추출이 끝나면 바로 번역’을 끄세요."
                            )
                        }
                        _ => {}
                    }
                }
                if ui
                    .vertical_centered_justified(|ui| ui.button("현재 영역 시험 인식"))
                    .inner
                    .on_hover_text("현재 시각의 자막 영역 한 장만 읽습니다. 설정 변경 후 같은 장면으로 비교하세요.")
                    .clicked()
                {
                    if let Some(v) = self.video.clone() {
                        self.submit(Job::Test(v, self.time, self.region, self.settings.clone()));
                    }
                }
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("status-scroll")
                .max_height(110.)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(&self.status);
                    ui.small(&self.device_info);
                });
        });
        ui.add_space(4.);
    }
    pub(super) fn settings_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.show_setting_help, "설정 설명 함께 보기")
                .on_hover_text(
                    "짧은 설명을 표시합니다. 각 항목의 자세한 설명은 항상 펼칠 수 있습니다.",
                );
            if ui
                .add_enabled(!self.busy, egui::Button::new("설정 저장"))
                .on_hover_text("모델과 설정을 다음 실행에도 유지합니다.")
                .clicked()
            {
                self.submit(Job::SaveSettings(self.settings.clone()));
            }
        });
        ui.add_enabled_ui(!self.busy,|ui| {
            theme::card(ui,"모델",|ui| {
            egui::ComboBox::from_label("OCR 모델").selected_text(model_label(&self.settings.model)).show_ui(ui,|ui| {
                for id in [PADDLE_MODEL,PADDLE_MANGA_MODEL,MODEL,HAYAI_MODEL] {
                    if ui.selectable_value(&mut self.settings.model,id.into(),model_label(id)).changed(){
                        self.settings.revision="main".into();
                        self.device_info="선택 모델을 바꿨습니다. 모델 준비 버튼으로 실제 장치를 확인하세요.".into();
                    }
                }
            });
            if self.show_setting_help {ui.small(if self.settings.model==HAYAI_MODEL {"만화 글자 시험에서 점수가 높은 모델입니다. 방송 자막에서는 비교한 자료가 없으니 다른 모델과 같은 장면으로 견주어 보세요. 처음 준비할 때 약 630MB를 내려받습니다."}else if self.settings.model==PADDLE_MANGA_MODEL {"1.8을 일본 만화의 세로쓰기와 손글씨로 더 학습시킨 모델입니다. 두 줄 자막의 줄바꿈을 살리고 후리가나는 뺍니다. 처음 준비할 때 약 1.6GB를 내려받습니다."}else if self.settings.model==PADDLE_MODEL {"컬러·여러 줄 영역을 시험할 수 있습니다. CPT보다 느릴 수 있으며 결과 검토가 필요합니다."}else{"가벼운 일본어 인식 모델입니다. 세로 자막 튜닝 모델(models 폴더)이 있으면 영역 안의 글자를 자동 검출해 읽으므로 영역을 넉넉히 잡아도 됩니다. 없으면 한 줄에 가까운 영역으로 시험하세요."});}
            egui::ComboBox::from_label("처리 장치").selected_text(match self.settings.device.as_str(){"cuda"=>"NVIDIA GPU (CUDA)","cpu"=>"CPU",_=>"자동 · GPU 우선"}).show_ui(ui,|ui| {
                for (id,label) in [("auto","자동 · GPU 우선"),("cuda","NVIDIA GPU (CUDA)"),("cpu","CPU")] {ui.selectable_value(&mut self.settings.device,id.into(),label);}
            });
            if self.show_setting_help {ui.small("자동은 CUDA가 가능하면 GPU, 아니면 CPU를 사용합니다. CPU는 느릴 수 있습니다. 위의 실제 장치 표시를 확인하세요.");}
            if ui.button("모델 준비 / GPU 확인").clicked(){self.submit(Job::Init(self.settings.clone()));}
            });
            self.ai_card(ui);
            theme::card(ui,"검사할 장면 수",|ui| {
            egui::ComboBox::from_label("샘플링 FPS").selected_text(format!("{}FPS · 1초에 약 {}장",self.settings.fps,self.settings.fps)).show_ui(ui,|ui| {
                for fps in [1,2,3,5] {ui.selectable_value(&mut self.settings.fps,fps,format!("{fps}FPS · 1초에 약 {fps}장"));}
            });
            guide::hint(ui,"fps",self.show_setting_help);
            if let Some(v)=&self.video {ui.small(format!("현재 영상 {:.1}초 → 약 {}장 검사 예정 (영상 시간 정보에 따라 달라짐)",v.duration,(v.duration*self.settings.fps as f64).ceil() as u64));}
            });
            if self.settings.is_paddle() {theme::card(ui,"Paddle 모델 세부 설정",|ui| {
                ui.label(format!("입력 면적 상한 · 약 {:.2}MP",self.settings.vl_max_pixels as f64/1_000_000.));
                ui.add(egui::Slider::new(&mut self.settings.vl_max_pixels,65536..=1605632).text("픽셀 면적"));
                ui.horizontal_wrapped(|ui| {for (value,label) in [(501760,"0.5MP 절약"),(1003520,"1.0MP 기본"),(1605632,"1.6MP 세밀")]{if ui.small_button(label).clicked(){self.settings.vl_max_pixels=value;}}});
                guide::hint(ui,"pixels",self.show_setting_help);
                ui.add_space(6.);
                ui.add(egui::Slider::new(&mut self.settings.vl_max_tokens,16..=1024).text("출력 상한 (토큰)"));
                guide::hint(ui,"tokens",self.show_setting_help);
                if ui.button("Paddle 권장 시작값 적용").on_hover_text("1FPS / 입력 1.0MP / 출력 512토큰 / 전처리 끔. 모델·장치·실행 경로는 바꾸지 않습니다.").clicked(){
                    self.settings.fps=1;self.settings.vl_max_pixels=1003520;self.settings.vl_max_tokens=512;
                    self.settings.upscale=false;self.settings.gray=false;self.settings.contrast=0.;self.settings.sharpen=false;self.settings.fast=false;
                    self.status="권장 시작값을 적용했습니다. 같은 장면에서 시험 인식하고, 유지하려면 설정 저장을 누르세요.".into();
                }
            });}
            theme::card(ui,"읽을 글자 고르기",|ui| {
            if self.settings.beside_paddle() {ui.checkbox(&mut self.settings.detect_text,"글자 영역 자동 검출 후 인식");guide::hint(ui,"detect",self.show_setting_help);}
            ui.checkbox(&mut self.settings.outlined_only,"테두리 있는 흰 글자만 인식");guide::hint(ui,"outline",self.show_setting_help);
            });
            theme::card(ui,"이미지 전처리",|ui| {
            ui.small("기본은 원본 컬러입니다. 한 항목씩 바꾸며 같은 장면을 시험하세요.");
            ui.checkbox(&mut self.settings.upscale,"이미지 2배 확대");guide::hint(ui,"upscale",self.show_setting_help);
            ui.checkbox(&mut self.settings.gray,"흑백(회색조) 변환");guide::hint(ui,"gray",self.show_setting_help);
            ui.checkbox(&mut self.settings.sharpen,"선명하게 처리");guide::hint(ui,"sharpen",self.show_setting_help);
            ui.add(egui::Slider::new(&mut self.settings.contrast,-50.0..=100.0).text("대비 · 0은 원본"));guide::hint(ui,"contrast",self.show_setting_help);
            if ui.small_button("전처리를 원본으로 되돌리기").clicked(){self.settings.upscale=false;self.settings.gray=false;self.settings.sharpen=false;self.settings.contrast=0.;}
            });
            theme::card(ui,"중복 정리·재사용",|ui| {
            ui.checkbox(&mut self.settings.merge_similar,"연속된 같은 자막 통합");guide::hint(ui,"merge",self.show_setting_help);
            ui.checkbox(&mut self.settings.skip_same,"같은 자막이 이어지면 건너뛰며 읽기");guide::hint(ui,"skip",self.show_setting_help);
            ui.checkbox(&mut self.settings.fast,"완전히 같은 이미지 바로 재사용");guide::hint(ui,"reuse",self.show_setting_help);
            });
            theme::card(ui,"자막 시각",|ui| {
            ui.checkbox(&mut self.settings.fit_times,"자막이 바뀌는 순간에 시각 맞추기");guide::hint(ui,"times",self.show_setting_help);
            });
            theme::card(ui,"저장 공간",|ui| {
            ui.checkbox(&mut self.settings.drop_frames,"추출이 끝나면 준비용 화면 그림 지우기");guide::hint(ui,"frames",self.show_setting_help);
            });
            theme::card(ui,"배경 오인식",|ui| {
            ui.checkbox(&mut self.settings.doubts,"배경 오인식 찾기");guide::hint(ui,"doubts",self.show_setting_help);
            });
            theme::card(ui,"자막 색",|ui| {
            ui.checkbox(&mut self.settings.colors,"글자색·테두리색 찾기");guide::hint(ui,"colors",self.show_setting_help);
            });
            ui.collapsing("고급 설정 · 모델 버전 / 실행 경로",|ui| {
                if self.settings.pinned() {ui.small("이 모델은 시험하고 확인한 버전으로 고정했습니다.");}
                else {ui.label("모델 버전 (보통 main 유지)");ui.text_edit_singleline(&mut self.settings.revision);
                ui.small("특정 모델 커밋으로 고정할 때만 바꾸세요. 숫자가 크다고 정확도가 오르는 값이 아닙니다.");}
                for (label,value) in [("Python · CPT용",&mut self.settings.python),("Python · Paddle·Hayai용",&mut self.settings.vl_python),("OCR 워커 파일",&mut self.settings.worker),("FFmpeg 실행 파일",&mut self.settings.ffmpeg),("FFprobe 실행 파일",&mut self.settings.ffprobe)]{ui.label(label);ui.text_edit_singleline(value);}
                ui.small("CPT는 .venv, Paddle과 Hayai는 .venv-vl을 사용합니다. 경로에 따옴표나 실행 인수를 붙이지 마세요. 정상 실행된다면 바꾸지 않아도 됩니다.");
            });
        });
        ui.separator();

        if !self.diagnostic_details.is_empty() {
            ui.collapsing("오류·진단 원문", |ui| {
                ui.label("문제 해결을 위한 기술 정보입니다.");
                ui.label(&self.diagnostic_details);
            });
        }
        if ui.button("설정 설명 / 사용 안내 열기").clicked() {
            self.guide_open = true;
            self.guide_topic = Topic::Settings;
        }
    }
}
