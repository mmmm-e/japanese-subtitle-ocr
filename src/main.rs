#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use eframe::egui;
mod ai_ui;
mod batch_ui;
mod cells;
#[cfg(test)]
mod gui_tests;
mod look_ui;
mod results_ui;
mod service;
mod settings_ui;
mod table;
mod theme;
mod translate_ui;
mod video_ui;
use japanese_subtitle_ocr::font::{self, Font, Look};
use japanese_subtitle_ocr::guide::{self, Topic};
use japanese_subtitle_ocr::history::History;
use japanese_subtitle_ocr::playback::{PlaybackEvent, Player};
use japanese_subtitle_ocr::regions::{self, Presets};
use japanese_subtitle_ocr::*;
use service::{service, Event, Job};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
};

const SETTINGS: &str = "settings.json";
/// Fonts of the user, for subtitles.
const FONT_FOLDER: &str = "fonts";
/// Whether a key was just pressed while no text box or button has the keyboard. Holding it
/// down counts once, as every jump in the video starts the player anew.
fn shortcut(ctx: &egui::Context, wanted: egui::Key) -> bool {
    let pressed = |i: &egui::InputState| {
        i.events.iter().any(|e| {
            matches!(e, egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } if *key == wanted && modifiers.is_none())
        })
    };
    ctx.memory(|m| m.focused().is_none()) && ctx.input(pressed)
}
struct Studio {
    service: thread::JoinHandle<()>,
    settings: Settings,
    batch: batch_ui::BatchUi,
    video: Option<Video>,
    texture: Option<egui::TextureHandle>,
    region: Region,
    other_region: Region,
    dual_regions: bool,
    selected_region: usize,
    presets: Presets,
    preset_name: String,
    time: f64,
    rows: Vec<Segment>,
    status: String,
    device_info: String,
    busy: bool,
    progress: f32,
    tx: Sender<Job>,
    rx: Receiver<Event>,
    cancel: Arc<AtomicBool>,
    drag: Option<(egui::Pos2, Region, u8)>,
    export_format: usize,
    diagnostic: Option<u32>,
    player: Player,
    pending_results: Option<PathBuf>,
    pending_batch_scan: bool,
    playing: bool,
    player_loaded: bool,
    scrubbing: bool,
    show_subtitles: bool,
    volume: f32,
    playback_status: String,
    guide_open: bool,
    guide_topic: Topic,
    show_setting_help: bool,
    diagnostic_details: String,
    selected_rows: BTreeSet<usize>,
    history: History,
    /// Table before a running merge; becomes an undo step once its result arrives.
    pending_undo: Option<(&'static str, Vec<Segment>)>,
    /// Rows of the last colour change, to tell a new change from a continued one.
    recolored: Vec<usize>,
    table: table::Table,
    look: Look,
    /// Whether looks are kept for the next start.
    keep_looks: bool,
    /// Changed, but not kept yet.
    looks_changed: bool,
    font_folder: PathBuf,
    own_files: font::Own,
    own_fonts: Vec<&'static Font>,
    /// Those of the app itself.
    usual_fonts: egui::FontDefinitions,
    focused: bool,
    /// When something last went on, on the clock of egui.
    active: f64,
    theme: &'static theme::Palette,
    translate: translate_ui::TranslateUi,
    ai: ai_ui::AiUi,
    /// What the progress is about: translating instead of reading.
    translating: bool,
}
impl Studio {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let theme = theme::Palette::load();
        theme.apply(&cc.egui_ctx);
        let mut fonts = egui::FontDefinitions::default();
        for (path, lower) in [
            ("C:/Windows/Fonts/YuGothR.ttc", 0.),
            ("C:/Windows/Fonts/meiryo.ttc", 0.),
            ("C:/Windows/Fonts/malgun.ttf", 0.),
            // Sits high next to the other fonts, so move it down a little.
            ("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", 0.14),
            ("/System/Library/Fonts/AppleSDGothicNeo.ttc", 0.),
        ] {
            if let Ok(data) = std::fs::read(path) {
                let mut font = egui::FontData::from_owned(data);
                font.tweak.y_offset_factor += lower;
                fonts.font_data.insert(path.into(), font.into());
                fonts
                    .families
                    .get_mut(&egui::FontFamily::Proportional)
                    .unwrap()
                    .push(path.into());
            }
        }
        let (settings, settings_error) = match Settings::load(SETTINGS.as_ref()) {
            Ok(settings) => (settings, None),
            Err(e) => (Settings::default(), Some(format!("설정 파일 {SETTINGS}을 읽지 못해 기본 설정으로 시작했습니다. 파일을 고쳐 다시 실행하거나 ‘설정 저장’으로 새로 만드세요. 원래 파일은 settings.bak으로 남겨 둡니다.\n{e:#}"))),
        };
        let (presets, preset_error) = match Presets::load(regions::FILE.as_ref()) {
            Ok(presets) => (presets, None),
            Err(e) => (Presets::default(), Some(e)),
        };
        let mut app = Self::build(settings, presets, theme);
        app.look = theme::load_look();
        app.ai = ai_ui::AiUi::new(theme::load_ai(), ai::Keys::System);
        app.keep_looks = true;
        app.usual_fonts = fonts;
        app.font_folder = FONT_FOLDER.into();
        app.read_fonts();
        app.use_fonts(&cc.egui_ctx);
        app.diagnostic = std::env::args().any(|a| a == "--diagnostic").then_some(0);
        let errors: Vec<_> = [settings_error, preset_error]
            .into_iter()
            .flatten()
            .collect();
        if !errors.is_empty() {
            app.status = errors.join("\n");
            // Opening a video replaces the status at once.
            app.diagnostic_details = app.status.clone();
        }
        let mut args = std::env::args_os().skip(1);
        let mut video = None;
        while let Some(arg) = args.next() {
            if arg == "--results" {
                app.pending_results = args.next().map(PathBuf::from);
            } else if arg == "--batch-input" {
                app.batch.input = args
                    .next()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                app.batch.open = true;
                app.pending_batch_scan = true;
            } else if arg == "--batch-output" {
                app.batch.output = args
                    .next()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                app.batch.open = true;
                app.pending_batch_scan = true;
            } else if arg == "--batch" {
                app.batch.open = true;
            } else if arg == "--dual" {
                app.set_dual(true);
            } else if arg == "--guide-settings" {
                app.guide_open = true;
                app.guide_topic = Topic::Settings;
            } else if arg == "--guide" {
                app.guide_open = true;
            } else if arg != "--diagnostic" {
                video = Some(PathBuf::from(arg));
            }
        }
        if let Some(path) = video {
            app.submit(Job::Open(path, app.settings.clone()));
        }
        app
    }
    /// The app without a window, saved files or arguments.
    fn build(settings: Settings, presets: Presets, theme: &'static theme::Palette) -> Self {
        let (tx, jobs) = mpsc::channel();
        let (events, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        let service = thread::spawn(move || service(jobs, events, c));
        let mut app = Self {
            service,
            settings,
            batch: batch_ui::BatchUi::default(),
            video: None,
            texture: None,
            region: Region::default(),
            other_region: Region::default(),
            dual_regions: false,
            selected_region: 0,
            presets,
            preset_name: String::new(),
            time: 0.,
            rows: vec![],
            device_info: "모델 준비 전 — 아래에서 모델 준비 / GPU 확인을 누르세요.".into(),
            status:
                "MP4 / MKV / MOV 영상을 열거나 끌어오세요. 처음이라면 상단 사용 안내를 확인하세요."
                    .into(),
            busy: false,
            progress: 0.,
            tx,
            rx,
            cancel,
            drag: None,
            export_format: 0,
            player: Player::new(),
            pending_results: None,
            pending_batch_scan: false,
            playing: false,
            player_loaded: false,
            scrubbing: false,
            show_subtitles: true,
            volume: 0.8,
            playback_status: "준비됨".into(),
            guide_open: false,
            guide_topic: Topic::default(),
            show_setting_help: true,
            diagnostic_details: String::new(),
            selected_rows: BTreeSet::new(),
            history: History::default(),
            pending_undo: None,
            recolored: Vec::new(),
            table: Default::default(),
            look: Look::default(),
            keep_looks: false,
            looks_changed: false,
            font_folder: PathBuf::new(),
            own_files: Default::default(),
            own_fonts: vec![],
            usual_fonts: Default::default(),
            focused: true,
            active: 0.,
            theme,
            translate: Default::default(),
            ai: ai_ui::AiUi::new(Default::default(), ai::Keys::Memory(Default::default())),
            translating: false,
            diagnostic: None,
        };
        app.start_regions();
        app
    }
    fn submit(&mut self, job: Job) {
        if self.busy {
            return;
        }
        if matches!(&job, Job::Open(..) | Job::Batch(..)) {
            self.guide_open = false;
            self.stop_playback();
        }
        // What can be undone stays until there are other rows: the job may fail.
        if matches!(&job, Job::Open(..) | Job::Run(..) | Job::Import(..)) {
            self.pending_undo = None;
        }
        self.cancel.store(false, Ordering::Relaxed);
        self.busy = true;
        self.status = "작업 중… 오른쪽 상태 문구를 확인하세요.".into();
        if self.tx.send(job).is_err() {
            self.status = "작업 스레드에 연결하지 못했습니다. 프로그램을 다시 실행하세요.".into();
            self.busy = false;
            self.batch.active = false;
        }
    }
    fn header_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("일본어 자막 OCR");
            ui.separator();
            let page = (self.guide_open, self.batch.open);
            if ui
                .selectable_label(page == (false, false), "작업 화면")
                .clicked()
            {
                self.guide_open = false;
                self.batch.open = false;
            }
            if ui
                .selectable_label(page == (false, true), "폴더 일괄 추출")
                .clicked()
            {
                self.guide_open = false;
                self.batch.open = true;
            }
            ui.selectable_value(&mut self.guide_open, true, "사용 안내 · F1");
            ui.separator();
            if ui
                .add_enabled(!self.busy, egui::Button::new("영상 열기"))
                .clicked()
            {
                self.choose_open();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.theme_picker(ui);
                let batch = self.batch.active || self.batch.open;
                let progress = if batch {
                    self.batch.progress()
                } else {
                    self.progress
                };
                if self.busy || progress > 0. {
                    ui.add(
                        egui::ProgressBar::new(progress)
                            .desired_width(170.)
                            .text(format!(
                                "{} {:.0}%",
                                if batch {
                                    "일괄 처리"
                                } else if self.translating {
                                    "번역"
                                } else {
                                    "자막 인식"
                                },
                                progress * 100.
                            )),
                    );
                }
                if self.batch.active {
                    let stopping = self.batch.stop.load(Ordering::Relaxed);
                    let label = if stopping {
                        "중지 예약됨"
                    } else {
                        "현재 영상 완료 후 중지"
                    };
                    if ui
                        .add_enabled(!stopping, egui::Button::new(label))
                        .clicked()
                    {
                        self.batch.stop.store(true, Ordering::Relaxed);
                    }
                } else if self.busy && ui.button("작업 취소").clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                }
            });
        });
    }
    fn theme_picker(&mut self, ui: &mut egui::Ui) {
        let mut picked = None;
        egui::ComboBox::from_id_salt("theme")
            .selected_text(self.theme.name)
            .width(170.)
            .height(560.)
            .show_ui(ui, |ui| {
                for (title, dark) in [("어두운 테마", true), ("밝은 테마", false)] {
                    ui.small(title);
                    for theme in theme::THEMES.iter().filter(|t| t.dark == dark) {
                        ui.horizontal(|ui| {
                            theme.swatch(ui);
                            if ui
                                .selectable_label(self.theme.id == theme.id, theme.name)
                                .clicked()
                            {
                                picked = Some(theme);
                            }
                        });
                    }
                    ui.add_space(4.);
                }
            })
            .response
            .on_hover_text("테마 색상. 고르면 바로 적용되고 다음 실행에도 유지됩니다.");
        if let Some(theme) = picked {
            self.theme = theme;
            theme.apply(ui.ctx());
            if let Err(e) = theme.save() {
                self.status = format!("테마를 저장하지 못해 이번 실행에만 적용합니다: {e}");
            }
        }
    }
    fn choose_open(&mut self) {
        self.stop_playback();
        let tx = self.tx.clone();
        let s = self.settings.clone();
        self.busy = true;
        self.cancel.store(false, Ordering::Relaxed);
        thread::spawn(move || {
            let path = rfd::FileDialog::new()
                .add_filter("영상", &["mp4", "mkv", "mov"])
                .pick_file();
            if let Some(p) = path {
                let _ = tx.send(Job::Open(p, s));
            } else {
                let _ = tx.send(Job::Noop);
            }
        });
    }
    fn draw(&mut self, ctx: &egui::Context) {
        self.pages(ctx);
        // Files are put into the folder while another window is in front. New fonts are there
        // from the next frame on, so this must be the last thing in this one.
        let focused = ctx.input(|i| i.focused);
        if focused && !self.focused && self.read_fonts() {
            self.use_fonts(ctx);
            ctx.request_repaint();
        }
        self.focused = focused;
        self.plan_next_frame(ctx);
    }
    /// Everything of one frame: first what the other threads sent, then the page that is open.
    fn pages(&mut self, ctx: &egui::Context) {
        self.finish_before_closing(ctx);
        self.take_picture(ctx);
        self.receive(ctx);
        self.start_waiting_jobs();
        self.follow_player(ctx);
        if !self.busy {
            if let Some(path) =
                ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()))
            {
                self.submit(Job::Open(path, self.settings.clone()));
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F1)) {
            self.guide_open = !self.guide_open;
        }
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::side_top_panel(&ctx.style())
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ctx, |ui| self.header_ui(ui));
        if self.scrubbing && (self.guide_open || self.batch.open) {
            // Without the slider in view, nothing tells when it is let go.
            self.scrubbing = false;
            self.seek_to(self.time, self.playing);
        }
        if self.guide_open {
            guide::page(ctx, &mut self.guide_topic, &self.settings);
            return;
        }
        if self.batch.open {
            self.batch_page(ctx);
            return;
        }
        self.video_keys(ctx);
        egui::SidePanel::right("settings")
            .default_width(380.)
            .resizable(true)
            .show(ctx, |ui| {
                ui.add_space(4.);
                self.actions_ui(ui);
                egui::ScrollArea::vertical()
                    .id_salt("settings-scroll")
                    .show(ui, |ui| self.settings_ui(ui));
            });
        egui::TopBottomPanel::bottom("results")
            .default_height(300.)
            .resizable(true)
            .show(ctx, |ui| self.results_ui(ui));
        self.translate_window(ctx);
        egui::CentralPanel::default().show(ctx, |ui| self.video_ui(ui));
    }
    /// A running folder extraction gets to save the subtitles of the video it is at.
    fn finish_before_closing(&mut self, ctx: &egui::Context) {
        if self.batch.active && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.batch.request_close();
            self.status = "현재 영상의 자막을 저장한 뒤 프로그램을 종료합니다.".into();
        }
    }
    /// Saves how the window looks once everything has settled, if the program was started for that.
    fn take_picture(&mut self, ctx: &egui::Context) {
        if let Some(frames) = self
            .diagnostic
            .as_mut()
            .filter(|_| !self.busy && self.pending_results.is_none() && !self.pending_batch_scan)
        {
            *frames += 1;
            if *frames == 20 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            }
            let shot = ctx.input(|i| {
                i.events.iter().find_map(|e| {
                    if let egui::Event::Screenshot { image, .. } = e {
                        Some(image.clone())
                    } else {
                        None
                    }
                })
            });
            if let Some(shot) = shot {
                thread::spawn(move || {
                    let bytes: Vec<u8> = shot.pixels.iter().flat_map(|p| p.to_array()).collect();
                    if let Some(img) =
                        image::RgbaImage::from_raw(shot.size[0] as u32, shot.size[1] as u32, bytes)
                    {
                        let _ = std::fs::create_dir_all(".cache");
                        let _ = img.save(".cache/gui-diagnostic.png");
                    }
                });
                self.diagnostic = None;
            }
        }
    }
    /// What the thread with the jobs has to say.
    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::BatchFolder(input, path) => self.set_batch_folder(input, path),
                Event::BatchPlan(plan) => self.batch.ready(plan),
                Event::BatchUpdate(event) => self.batch_event(event),
                Event::Video(v) => {
                    // The old one could still be started while the new one was being opened.
                    self.stop_playback();
                    self.table_changed();
                    self.history.clear();
                    self.pending_undo = None;
                    self.selected_rows.clear();
                    self.translate.input.clear();
                    // Another video has nothing in common with what was copied.
                    if self.video.as_ref().is_some_and(|old| old.path != v.path) {
                        self.translate.copied = None;
                    }
                    self.video = Some(v);
                    self.time = 0.;
                    self.rows.clear();
                    self.progress = 0.;
                    self.start_regions();
                }
                Event::Image(img) => self.set_image(ctx, img.to_rgba8()),
                Event::Info(s) => self.status = s,
                Event::Device(s) => self.device_info = s,
                Event::Details(s) => self.diagnostic_details = s,
                Event::Error(s) => {
                    self.diagnostic_details = s;
                    self.status =
                        "작업을 완료하지 못했습니다. 아래 오류·진단 원문에서 원인을 확인하세요."
                            .into();
                }
                Event::Progress(p) => {
                    self.progress = p;
                    self.translating = false;
                }
                Event::Translating(p) => {
                    self.progress = p;
                    self.translating = true;
                }
                Event::Translated(rows) => {
                    let before = std::mem::replace(&mut self.rows, rows);
                    self.history.replaced("AI 번역", before);
                    self.table_changed();
                }
                Event::Models(of, models) => self.ai.set_models(of, models),
                Event::Rows(rows) => {
                    if let Some((what, before)) = self.pending_undo.take() {
                        self.history.replaced(what, before);
                    } else {
                        self.history.clear();
                    }
                    let sides = rows.iter().any(|r| r.lane != SubtitleLane::Single);
                    if sides && !self.dual_regions {
                        self.set_dual(true);
                    }
                    self.rows = rows;
                    self.selected_rows.clear();
                    self.table_changed();
                }
                Event::Done => {
                    self.busy = false;
                    self.pending_undo = None;
                    if self.batch.active {
                        self.batch.active = false;
                        if let Some(start) = self.batch.started.take() {
                            self.batch.elapsed = start.elapsed().as_secs_f64();
                        }
                    }
                    if self.batch.close_when_done {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }
    }
    /// Jobs from the command line.
    fn start_waiting_jobs(&mut self) {
        if !self.busy {
            if let Some(path) = self.pending_results.take() {
                self.submit(Job::Import(path));
            }
        }
        if !self.busy && self.pending_batch_scan {
            self.pending_batch_scan = false;
            if !self.batch.input.is_empty() && !self.batch.output.is_empty() {
                self.submit(Job::ScanBatch(
                    PathBuf::from(&self.batch.input),
                    PathBuf::from(&self.batch.output),
                    self.batch.format,
                ));
            }
        }
    }
    /// Shows the picture the player is at, and tells what became of the playback.
    fn follow_player(&mut self, ctx: &egui::Context) {
        let (frame, events) = self.player.poll();
        if let Some(frame) = frame {
            if !self.scrubbing {
                self.time = frame.time;
                self.set_image(ctx, frame.image);
            }
        }
        for event in events {
            match event {
                PlaybackEvent::Ready { audio } => {
                    self.playback_status = if audio {
                        "영상과 소리 재생 준비됨"
                    } else {
                        "무음 영상 재생 — 오디오 트랙이나 출력 장치가 없습니다."
                    }
                    .into()
                }
                PlaybackEvent::Notice(s) => {
                    self.playback_status =
                        "소리를 재생하지 못해 무음으로 진행합니다. 오류·진단 원문을 확인하세요."
                            .into();
                    self.diagnostic_details = s;
                }
                PlaybackEvent::Error(s) => {
                    self.player_loaded = false;
                    self.playing = false;
                    self.playback_status =
                        "영상을 재생하지 못했습니다. 오류·진단 원문을 확인하세요.".into();
                    self.diagnostic_details = s;
                }
                PlaybackEvent::Ended => {
                    self.player_loaded = false;
                    self.playing = false;
                    if let Some(v) = &self.video {
                        self.time = v.duration;
                    }
                    self.playback_status =
                        "영상이 끝났습니다. 재생을 누르면 처음부터 재생합니다.".into();
                }
            }
        }
    }
    fn video_keys(&mut self, ctx: &egui::Context) {
        if let Some(v) = self.video.as_ref().filter(|_| !self.scrubbing) {
            let duration = v.duration;
            if shortcut(ctx, egui::Key::Space) {
                self.toggle_play(duration);
            }
            for (key, step) in [(egui::Key::ArrowLeft, -5.), (egui::Key::ArrowRight, 5.)] {
                if shortcut(ctx, key) {
                    self.seek_to(self.time + step, self.playing);
                }
            }
        }
    }
    /// Looks in time for what the other threads send: often while something is going on, and only
    /// now and then once nothing has happened for a while.
    fn plan_next_frame(&mut self, ctx: &egui::Context) {
        const RESTLESS: f64 = 2.;
        let (now, used) = ctx.input(|i| (i.time, !i.events.is_empty()));
        if used || self.busy || self.diagnostic.is_some() {
            self.active = now;
        }
        let watching = self.playing && !self.guide_open && !self.batch.open;
        let pause = match now - self.active < RESTLESS {
            _ if watching => 16,
            true => 50,
            false => 500,
        };
        ctx.request_repaint_after(std::time::Duration::from_millis(pause));
    }
}
impl eframe::App for Studio {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.draw(ctx);
    }
}
impl Drop for Studio {
    fn drop(&mut self) {
        // Threads end with the program, but FFmpeg and the model would go on without it. So the
        // thread that started them gets a moment to stop them.
        const PATIENCE: std::time::Duration = std::time::Duration::from_secs(3);
        self.keep_ai();
        self.cancel.store(true, Ordering::Relaxed);
        let _ = self.tx.send(Job::Quit);
        let start = std::time::Instant::now();
        while !self.service.is_finished() && start.elapsed() < PATIENCE {
            thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
fn main() -> eframe::Result {
    // Locate the development/runtime bundle when launched from Explorer or another cwd.
    if !std::path::Path::new("worker/ocr_worker.py").exists() {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(root) = exe
                .ancestors()
                .skip(1)
                .find(|p| p.join("worker/ocr_worker.py").exists())
            {
                let _ = std::env::set_current_dir(root);
            }
        }
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440., 920.])
            .with_min_inner_size([1080., 680.]),
        ..Default::default()
    };
    eframe::run_native(
        "일본어 영상 자막 OCR Studio",
        options,
        Box::new(|cc| Ok(Box::new(Studio::new(cc)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2, Event as Input, PointerButton, Pos2};
    #[test]
    fn shortcuts_work_unless_something_is_being_typed() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        let mut frame = |events: Vec<Input>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(400., 300.))),
                events,
                ..Default::default()
            };
            let mut hit = false;
            let _ = ctx.run(input, |ctx| {
                hit = shortcut(ctx, egui::Key::Space);
                assert!(!shortcut(ctx, egui::Key::ArrowLeft), "another key");
                egui::CentralPanel::default().show(ctx, |ui| ui.text_edit_multiline(&mut text));
            });
            (hit, text.clone())
        };
        let key = |pressed, modifiers| Input::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        let none = egui::Modifiers::NONE;
        let press = || vec![key(true, none), Input::Text(" ".into())];
        let click = |at| {
            [true, false].map(|pressed| {
                vec![
                    Input::PointerMoved(at),
                    Input::PointerButton {
                        pos: at,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: none,
                    },
                ]
            })
        };
        frame(vec![]);
        assert!(frame(press()).0);
        assert!(!frame(press()).0, "holding the key down counts once");
        frame(vec![key(false, none)]);
        assert!(!frame(vec![key(true, egui::Modifiers::CTRL)]).0);
        frame(vec![key(false, none)]);
        for events in click(pos2(30., 20.)) {
            frame(events);
        }
        assert_eq!(frame(press()), (false, " ".into()), "a space in the text");
        frame(vec![key(false, none)]);
        for events in click(pos2(200., 280.)) {
            frame(events);
        }
        assert_eq!(frame(press()), (true, " ".into()));
    }
}
