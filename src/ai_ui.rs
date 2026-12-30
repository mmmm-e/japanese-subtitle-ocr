use super::{egui, theme, Job, Studio};
use japanese_subtitle_ocr::{
    ai::{Client, Config, Keys, Model, Provider},
    ai_translate, translate,
};
use std::{collections::BTreeMap, sync::Arc};

/// Where answers of the AI are kept, so that nothing is paid for twice.
const CACHE: &str = ".cache/translate";

pub struct AiUi {
    pub config: Config,
    pub keys: Keys,
    /// Changed, but not kept for the next start yet.
    pub changed: bool,
    /// Whether there is a key, as far as that was looked up.
    known: BTreeMap<Provider, bool>,
    typed_key: String,
    models: BTreeMap<Provider, Vec<Model>>,
    search: String,
}
impl AiUi {
    pub fn new(config: Config, keys: Keys) -> Self {
        Self {
            config,
            keys,
            changed: false,
            known: BTreeMap::new(),
            typed_key: String::new(),
            models: BTreeMap::new(),
            search: String::new(),
        }
    }
    fn has_key(&mut self) -> bool {
        let (keys, of) = (&self.keys, self.config.provider);
        *self
            .known
            .entry(of)
            .or_insert_with(|| matches!(keys.get(of), Ok(Some(_))))
    }
    fn set_key(&mut self, key: &str) -> anyhow::Result<()> {
        let of = self.config.provider;
        self.known.remove(&of);
        self.models.remove(&of);
        self.keys.set(of, key)
    }
    fn client(&self) -> anyhow::Result<Client> {
        Client::new(&self.config, self.keys.get(self.config.provider)?)
    }
    /// The AI for the subtitles, or what is still missing.
    pub fn translator(&self) -> anyhow::Result<Arc<Client>> {
        Ok(Arc::new(self.client()?.with_model()?.cached(CACHE)))
    }
    /// The AI that takes over after an extraction, if that is wanted.
    pub fn afterwards(&self) -> anyhow::Result<Option<Arc<Client>>> {
        self.config.auto.then(|| self.translator()).transpose()
    }
    pub fn set_models(&mut self, of: Provider, models: Vec<Model>) {
        self.models.insert(of, models);
    }
    /// What is used now, in a few words.
    pub fn label(&self) -> String {
        let model = self.config.choice().model;
        format!("{} · {model}", self.config.provider.label())
    }
}
impl Studio {
    /// Which AI translates, and how. Part of the settings.
    pub(super) fn ai_card(&mut self, ui: &mut egui::Ui) {
        let before = self.ai.config.clone();
        theme::card(ui, "AI 번역", |ui| {
            egui::ComboBox::from_label("번역할 AI")
                .selected_text(self.ai.config.provider.label())
                .width(210.)
                .show_ui(ui, |ui| {
                    for p in Provider::ALL {
                        ui.selectable_value(&mut self.ai.config.provider, p, p.label());
                    }
                });
            if self.ai.config.provider != before.provider {
                self.ai.typed_key.clear();
                self.ai.search.clear();
            }
            let ready = match self.ai.config.provider {
                Provider::Local => {
                    self.server_ui(ui);
                    true
                }
                _ => self.key_ui(ui),
            };
            self.model_ui(ui, ready);
            let provider = self.ai.config.provider;
            let effort = &mut self.ai.config.choice_mut().effort;
            egui::ComboBox::from_label("생각하는 정도")
                .selected_text(effort.label())
                .show_ui(ui, |ui| {
                    for &e in provider.efforts() {
                        ui.selectable_value(effort, e, e.label());
                    }
                })
                .response
                .on_hover_text("번역하기 전에 AI가 얼마나 따져 볼지 정합니다. 많을수록 느리고 토큰을 더 씁니다. 모델에 따라 받아들이지 않는 단계가 있습니다. 그때는 ‘모델 기본값’으로 두세요.");
            ui.label("이름·말투 지정 (비워도 됩니다)");
            ui.add(
                egui::TextEdit::multiline(&mut self.ai.config.notes)
                    .id_salt("ai-notes")
                    .hint_text("田中 = 다나카\n주인공은 반말, 점원은 존댓말")
                    .desired_width(f32::INFINITY)
                    .desired_rows(3),
            );
            ui.checkbox(&mut self.ai.config.auto, "추출이 끝나면 바로 번역")
                .on_hover_text("한 영상을 추출하면 결과 표가 번역문으로 바뀌고, 폴더 일괄 추출에서는 원문과 번역 자막을 따로 저장합니다.");
            if self.show_setting_help {
                ui.small(match provider {
                    Provider::Local => "자막 글자를 위 주소의 서버로만 보냅니다. Ollama나 LM Studio에서 모델을 받고 서버를 켜 두세요. 이름에 cloud가 붙은 Ollama 모델은 이 PC가 아니라 인터넷에서 돌아갑니다. 그래픽카드를 함께 쓰지 않도록 번역하기 전에 OCR 모델을 내립니다.",
                    Provider::Gemini => "자막 글자만 Google로 보냅니다. 무료로 쓰는 키는 보낸 내용을 Google이 제품 개선에 쓸 수 있습니다. API 키는 설정 파일이 아니라 Windows 자격 증명 관리자에 저장합니다.",
                    _ => "자막 글자만 이 회사로 보내며, 쓴 만큼 요금이 나옵니다. API 키는 설정 파일이 아니라 Windows 자격 증명 관리자에 저장합니다.",
                });
            }
        });
        self.ai.changed |= self.ai.config != before;
        // Not at every letter that is typed.
        if self.ai.changed && !ui.ctx().wants_keyboard_input() {
            self.keep_ai();
        }
    }
    pub(super) fn keep_ai(&mut self) {
        if std::mem::take(&mut self.ai.changed) && self.keep_looks {
            if let Err(e) = theme::save_ai(&self.ai.config) {
                self.status = format!("AI 번역 설정을 저장하지 못해 이번 실행에만 적용합니다: {e}");
            }
        }
    }
    fn server_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("서버 주소");
            let server = &mut self.ai.config.server;
            let typed = ui.add(egui::TextEdit::singleline(server).desired_width(135.));
            let mut other = typed.changed();
            for (name, address) in [
                ("Ollama", "http://localhost:11434"),
                ("LM Studio", "http://localhost:1234"),
            ] {
                if ui.small_button(name).on_hover_text(address).clicked() {
                    *server = address.into();
                    other = true;
                }
            }
            if other {
                self.ai.models.remove(&Provider::Local);
            }
        });
    }
    /// Returns whether there is a key.
    fn key_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let has = self.ai.has_key();
        let mut new = None;
        ui.horizontal(|ui| {
            if has {
                ui.label("API 키 저장됨");
                if ui
                    .small_button("키 지우기")
                    .on_hover_text("Windows 자격 증명 관리자에서 이 키를 지웁니다.")
                    .clicked()
                {
                    new = Some(String::new());
                }
            } else {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.ai.typed_key)
                        .password(true)
                        .hint_text("API 키 붙여넣기")
                        .desired_width(200.),
                );
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let typed = !self.ai.typed_key.trim().is_empty();
                let save = ui.add_enabled(typed, egui::Button::new("키 저장"));
                if typed && (save.clicked() || entered) {
                    new = Some(std::mem::take(&mut self.ai.typed_key));
                }
            }
            if let Some((keys, prices)) = self.ai.config.provider.pages() {
                ui.hyperlink_to("키 만들기", keys);
                ui.hyperlink_to("요금", prices);
            }
        });
        let Some(key) = new else {
            return has;
        };
        match self.ai.set_key(&key) {
            Ok(()) if key.trim().is_empty() => self.status = "API 키를 지웠습니다.".into(),
            // Shows at once whether the key works.
            Ok(()) => self.load_models(),
            Err(e) => self.status = format!("{e:#}"),
        }
        self.ai.has_key()
    }
    fn load_models(&mut self) {
        match self.ai.client() {
            Ok(client) => {
                self.submit(Job::Models(client));
                self.status = "쓸 수 있는 모델을 불러오는 중…".into();
            }
            Err(e) => self.status = format!("{e:#}"),
        }
    }
    fn model_ui(&mut self, ui: &mut egui::Ui, ready: bool) {
        let choice = self.ai.config.choice();
        let known = self.ai.models.get(&self.ai.config.provider);
        let mut picked = None;
        let mut load = false;
        ui.horizontal(|ui| {
            let shown = match choice.model.as_str() {
                "" => "모델 고르기",
                id => id,
            };
            egui::ComboBox::from_id_salt("ai-model")
                .selected_text(shown)
                .width(230.)
                .height(420.)
                .truncate()
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.ai.search)
                            .hint_text("검색, 또는 모델 이름 직접 입력")
                            .desired_width(300.),
                    );
                    let typed = self.ai.search.trim();
                    let wanted = typed.to_lowercase();
                    let all = known.map_or(&[][..], |m| m);
                    for m in all {
                        let name = m.name.as_deref().unwrap_or("");
                        let hit = |s: &str| s.to_lowercase().contains(&wanted);
                        if !hit(&m.id) && !hit(name) {
                            continue;
                        }
                        let label = match name {
                            "" => m.id.clone(),
                            name => format!("{name} · {}", m.id),
                        };
                        if ui.selectable_label(m.id == choice.model, label).clicked() {
                            picked = Some(m.id.clone());
                        }
                    }
                    if !typed.is_empty() && !all.iter().any(|m| m.id == typed) {
                        if ui.button(format!("‘{typed}’ 그대로 쓰기")).clicked() {
                            picked = Some(typed.into());
                        }
                    } else if all.is_empty() {
                        ui.weak("‘목록 불러오기’를 누르면 지금 쓸 수 있는 모델이 나옵니다.");
                    }
                    if picked.is_some() {
                        ui.memory_mut(|m| m.close_popup());
                    }
                });
            load = ui
                .add_enabled(ready, egui::Button::new("목록 불러오기"))
                .on_hover_text("지금 쓸 수 있는 모델을 서비스에서 직접 받아 옵니다. 새로 나온 모델도 바로 나옵니다.")
                .on_disabled_hover_text("API 키를 먼저 저장하세요.")
                .clicked();
        });
        if let Some(model) = picked {
            self.ai.search.clear();
            self.ai.config.choice_mut().model = model;
        }
        if load {
            self.load_models();
        }
    }
    /// Translates the selected rows anew, or else all that still wait.
    pub(super) fn ai_button(&mut self, ui: &mut egui::Ui) {
        let selected = self.selected_rows.len();
        let waiting = self.rows.iter().filter(|r| ai_translate::waits(r)).count();
        let label = match selected {
            0 => format!("AI로 번역 ({waiting})"),
            n => format!("선택한 {n}개 AI로 번역"),
        };
        let button = ui
            .add_enabled(
                !self.busy && selected + waiting > 0,
                egui::Button::new(label),
            )
            .on_hover_text(format!("{}\n아직 번역하지 않은 자막을 번역합니다. 행을 선택하면 그 행만 원문에서 새로 번역합니다. 시간, 위치, 색은 그대로이고 되돌릴 수 있습니다. 어떤 AI를 쓸지는 오른쪽 설정의 ‘AI 번역’에서 정합니다.", self.ai.label()))
            .on_disabled_hover_text(if self.rows.iter().any(translate::is_translated) {
                "모두 번역했습니다. 다시 번역하려면 행을 선택하세요."
            } else {
                "번역할 일본어 자막이 없습니다."
            });
        if !button.clicked() {
            return;
        }
        match self.ai.translator() {
            Ok(client) => {
                let chosen: Vec<usize> = self.selected_rows.iter().copied().collect();
                let chosen = (!chosen.is_empty()).then_some(chosen);
                self.progress = 0.;
                self.submit(Job::Translate(client, self.rows.clone(), chosen));
            }
            Err(e) => self.status = format!("{e:#}"),
        }
    }
}
