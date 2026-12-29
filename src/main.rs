#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use eframe::egui;
mod ai_ui;
mod batch_ui;
#[cfg(test)]
mod gui_tests;
mod table;
mod theme;
mod translate_ui;
use japanese_subtitle_ocr::color::{self, TextColors};
use japanese_subtitle_ocr::font::{self, Font, Look};
use japanese_subtitle_ocr::guide::{self, Topic};
use japanese_subtitle_ocr::history::{self, History};
use japanese_subtitle_ocr::playback::{PlaybackEvent, Player};
use japanese_subtitle_ocr::regions::{self, Presets};
use japanese_subtitle_ocr::*;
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
enum Job {
    /// The program is closing.
    Quit,
    Noop,
    PickBatchFolder(bool),
    ScanBatch(PathBuf, PathBuf, batch::Format),
    Batch(Box<batch::Request>, Arc<AtomicBool>),
    Open(PathBuf, Settings),
    Init(Settings),
    Test(Video, f64, Region, Settings),
    /// With the AI that translates the result, if that is wanted.
    Run(Video, Vec<RegionTrack>, Settings, Option<Arc<ai::Client>>),
    /// The table, and the rows to translate anew instead of all that wait.
    Translate(Arc<ai::Client>, Vec<Segment>, Option<Vec<usize>>),
    Models(ai::Client),
    Export(PathBuf, Vec<Segment>, &'static Font, Look),
    Import(PathBuf),
    SaveSettings(Settings),
    Merge(Vec<Segment>),
    Colors(Vec<Segment>),
    Doubts(Vec<Segment>),
    MergeSelected(Vec<Segment>, Vec<usize>),
}
enum Event {
    BatchFolder(bool, Option<PathBuf>),
    BatchPlan(batch::Plan),
    BatchUpdate(batch::Event),
    Video(Video),
    Image(image::DynamicImage),
    Info(String),
    Device(String),
    Details(String),
    Progress(f32),
    Rows(Vec<Segment>),
    Translating(f32),
    /// The same rows as before with other words.
    Translated(Vec<Segment>),
    Models(ai::Provider, Vec<ai::Model>),
    Error(String),
    Done,
}
/// Whether the weights trained for vertical subtitles are in use (worker/backends.py).
fn tuned(info: &serde_json::Value) -> &'static str {
    match info["inference"]["adapter"].as_str() {
        Some("manga-subtitle-v1") => "\n세로 자막은 직접 학습시킨 모델로 읽습니다.",
        Some("manga-v1") => {
            "\n기본 CPT로 읽습니다. 학습시킨 세로 자막 모델은 models/manga-ocr-cpt-subtitle 폴더에 없습니다."
        }
        _ => "",
    }
}
/// Translates a table and returns what to tell the user.
fn translate(
    client: &ai::Client,
    rows: &[Segment],
    chosen: Option<&[usize]>,
    tx: &Sender<Event>,
    cancel: &AtomicBool,
) -> String {
    let _ = tx.send(Event::Translating(0.));
    let done = ai_translate::translate(client, rows, chosen, cancel, |p| {
        let _ = tx.send(Event::Translating(p));
    });
    client.release();
    let notice = done.notice();
    if done.translated > 0 {
        let _ = tx.send(Event::Translated(done.rows));
    }
    notice
}
const MODEL_LEFT: &str =
    "번역에 그래픽카드를 쓰도록 OCR 모델을 내렸습니다. 다음 인식 요청 때 다시 준비합니다.";
fn service(rx: Receiver<Job>, tx: Sender<Event>, cancel: Arc<AtomicBool>) {
    let mut worker: Option<Worker> = None;
    let mut signature = String::new();
    for job in rx {
        if matches!(job, Job::Quit) {
            return;
        }
        let needs_model = matches!(
            &job,
            Job::Init(..) | Job::Test(..) | Job::Run(..) | Job::Batch(..)
        );
        let result = (|| -> anyhow::Result<()> {
            match job {
                Job::PickBatchFolder(input) => {
                    let path = rfd::FileDialog::new()
                        .set_title(if input {
                            "하위 영상을 검색할 입력 폴더"
                        } else {
                            "자막을 저장할 출력 폴더"
                        })
                        .pick_folder();
                    tx.send(Event::BatchFolder(input, path))?;
                }
                Job::ScanBatch(input, output, format) => {
                    let plan = batch::scan(&input, &output, format, &cancel)?;
                    tx.send(Event::Info(plan.notice()))?;
                    tx.send(Event::BatchPlan(plan))?;
                }
                Job::Batch(request, stop) => {
                    // Release the interactive worker before creating a resident batch worker.
                    worker = None;
                    signature.clear();
                    let report = batch::run(
                        &request,
                        &cancel,
                        &stop,
                        || {
                            let w = Worker::start(&request.settings, &cancel)?;
                            tx.send(Event::Device(format!(
                                "실제 장치: {} | {}{}",
                                w.info["device"].as_str().unwrap_or("확인 중"),
                                w.info["gpu"].as_str().unwrap_or("CPU"),
                                tuned(&w.info)
                            )))?;
                            tx.send(Event::Details(serde_json::to_string_pretty(&w.info)?))?;
                            Ok(Box::new(w))
                        },
                        |event| {
                            let _ = tx.send(Event::BatchUpdate(event));
                        },
                    )?;
                    let report_dir = std::path::Path::new(".cache");
                    if std::fs::create_dir_all(report_dir).is_ok() {
                        let _ = std::fs::write(
                            report_dir.join("batch-last-report.json"),
                            serde_json::to_vec_pretty(&report)?,
                        );
                    }
                    tx.send(Event::Device("일괄 처리 워커가 종료되었습니다. 다음 인식 요청 때 모델을 다시 준비합니다.".into()))?;
                }
                Job::Merge(rows) => {
                    let report = temporal::merge_repeated_segments(&rows, &cancel)?;
                    tx.send(Event::Info(format!("연속 중복 정리 완료: {}개 → {}개. 후보가 다른 {}개 구간은 검토하세요. 이미지 근거를 확보하지 못한 경우는 자동 통합하지 않았습니다.",rows.len(),report.segments.len(),report.uncertain)))?;
                    tx.send(Event::Rows(report.segments))?;
                }
                Job::Colors(mut rows) => {
                    color::colorize(&mut rows, color::stored_pictures, &cancel)?;
                    let found = rows.iter().filter(|r| r.colors.is_some()).count();
                    tx.send(Event::Info(format!(
                        "자막 {}개 중 {found}개에 색이 있습니다. 색이 다르면 표에서 직접 고치세요.",
                        rows.len()
                    )))?;
                    tx.send(Event::Rows(rows))?;
                }
                Job::Doubts(mut rows) => {
                    let judged =
                        color::examine(&mut rows, color::stored_pictures, false, true, &cancel)?;
                    tx.send(Event::Info(doubt::notice(&rows, judged)))?;
                    tx.send(Event::Rows(rows))?;
                }
                Job::MergeSelected(rows, selected) => {
                    let result = temporal::merge_selected_segments(&rows, &selected)?;
                    tx.send(Event::Info("선택한 행을 합쳤습니다. 문구가 다르면 인식 후보에서 대표 문구를 고르거나 직접 수정하세요. 되돌리기도 가능합니다.".into()))?;
                    tx.send(Event::Rows(result))?;
                }
                Job::Translate(client, rows, chosen) => {
                    if client.is_local() && worker.take().is_some() {
                        tx.send(Event::Device(MODEL_LEFT.into()))?;
                    }
                    tx.send(Event::Info(format!("{}로 번역하는 중…", client.model())))?;
                    let notice = translate(&client, &rows, chosen.as_deref(), &tx, &cancel);
                    tx.send(Event::Info(notice))?;
                }
                Job::Models(client) => match client.models(&cancel) {
                    Ok(found) => {
                        tx.send(Event::Info(format!(
                            "{}에서 모델 {}개를 불러왔습니다. ‘AI 번역’에서 고르세요.",
                            client.provider().label(),
                            found.len()
                        )))?;
                        tx.send(Event::Models(client.provider(), found))?;
                    }
                    Err(e) if cancel.load(Ordering::Relaxed) => return Err(e),
                    Err(e) => tx.send(Event::Info(format!(
                        "모델 목록을 불러오지 못했습니다. {e:#}"
                    )))?,
                },
                Job::SaveSettings(s) => {
                    s.save(SETTINGS.as_ref())?;
                    tx.send(Event::Info(
                        "설정을 저장했습니다. 다음 실행에도 유지됩니다.".into(),
                    ))?;
                }
                Job::Noop => {
                    tx.send(Event::Info("준비됨".into()))?;
                }
                Job::Open(path, s) => {
                    let v = probe(&path, &s, &cancel)?;
                    let img = preview(&v, 0., &s, &cancel)?;
                    tx.send(Event::Video(v))?;
                    tx.send(Event::Image(img))?;
                    tx.send(Event::Info(
                        "영상을 열었습니다. 재생을 일시정지하고 초록 자막 영역을 지정한 뒤 시험 인식하세요.".into(),
                    ))?;
                }
                Job::Import(path) => {
                    let rows = load_results(&path)?;
                    tx.send(Event::Rows(rows))?;
                    tx.send(Event::Info(
                        "결과를 불러왔습니다. 재생하면 추출 자막을 함께 확인할 수 있습니다.".into(),
                    ))?;
                }
                Job::Export(path, rows, font, look) => {
                    export_with(&path, &rows, font, &look)?;
                    let mut done = format!("저장했습니다: {}", path.display());
                    let failed = rows.iter().filter(|r| has_failed(&r.text)).count();
                    if failed > 0 && path.extension() != Some("json".as_ref()) {
                        done += &format!("\n읽지 못한 자막 {failed}개는 ‘{FAILED_TEXT}’ 표시를 빼고 저장했습니다. 표에서 고친 뒤 다시 저장하면 들어갑니다.");
                    }
                    tx.send(Event::Info(done))?;
                }
                other => {
                    let s = match &other {
                        Job::Init(s) | Job::Test(_, _, _, s) | Job::Run(_, _, s, _) => s,
                        _ => unreachable!(),
                    };
                    let sig = s.worker_signature();
                    // It may have ended by itself since the last job.
                    if worker.as_mut().is_some_and(|w| !w.running()) {
                        worker = None;
                    }
                    if worker.is_none() || signature != sig {
                        tx.send(Event::Info(
                            "모델 준비 중… 처음에는 다운로드에 몇 분 이상 걸릴 수 있습니다.".into(),
                        ))?;
                        worker = None;
                        worker = Some(Worker::start(s, &cancel)?);
                        signature = sig;
                    }
                    let w = worker.as_mut().unwrap();
                    tx.send(Event::Device(format!(
                        "실제 장치: {} | {}{}\nPyTorch {} / CUDA 빌드 {}{}",
                        w.info["device"].as_str().unwrap_or("확인 중"),
                        w.info["gpu"].as_str().unwrap_or("확인 중"),
                        tuned(&w.info),
                        w.info["torch_version"].as_str().unwrap_or("확인 중"),
                        w.info["torch_cuda"].as_str().unwrap_or("없음"),
                        if w.info["device"].as_str().unwrap_or("").starts_with("cpu") {
                            "\nCPU로 처리합니다. CUDA를 사용할 수 없거나 CPU를 선택한 상태입니다."
                        } else {
                            ""
                        }
                    )))?;
                    tx.send(Event::Details(serde_json::to_string_pretty(&w.info)?))?;
                    tx.send(Event::Info(format!(
                        "{} 준비 완료. 현재 영역을 먼저 시험 인식하세요.",
                        model_label(&s.model)
                    )))?;
                    match other {
                        Job::Init(_) => {}
                        Job::Test(v, t, r, s) => {
                            let img = preview(&v, t, &s, &cancel)?;
                            let crop = preprocess(r.crop(&img)?, &s);
                            let dir = video_cache(&v)?;
                            let p = dir.join("test-crop.png");
                            crop.save(&p)?;
                            let result = w.recognize(&p, &cancel)?;
                            let advice = if has_failed(&result.text) {
                                "\n끝까지 읽지 못했습니다. 영역을 줄이거나 Paddle이라면 출력 상한을 올려 다시 시험하세요."
                            } else {
                                ""
                            };
                            tx.send(Event::Info(format!(
                                "시험 인식 결과\n{}{advice}\n한 장 처리: {:.0}ms | 장치 {} | 모델 커밋 {}",
                                result.text, result.elapsed_ms, result.device, result.revision
                            )))?;
                        }
                        Job::Run(v, r, s, translator) => {
                            tx.send(Event::Info(
                                "검사할 프레임을 준비하는 중입니다. 취소할 수 있으며 아직 인식 진행률은 0%일 수 있습니다.".into(),
                            ))?;
                            let frames = sample(&v, &s, &cancel)?;
                            tx.send(Event::Info(format!(
                                "{}장 인식 중 | 장치 {} | GPU {}",
                                frames.len(),
                                w.info["device"].as_str().unwrap_or("확인 중"),
                                w.info["gpu"].as_str().unwrap_or("확인 중")
                            )))?;
                            let Extraction {
                                segments,
                                skipped,
                                judged,
                            } = extract_tracks(&v, &frames, &r, &s, w, &cancel, |p, rows| {
                                let _ = tx.send(Event::Progress(p));
                                let _ = tx.send(Event::Rows(rows.to_vec()));
                            })?;
                            let mut done = format!(
                                "추출 완료: {}개 구간입니다. 재생하며 검토한 뒤 파일로 저장하세요.",
                                segments.len()
                            );
                            if !skipped.is_empty() {
                                done = format!("{done}\n{}", skipped_notice(&skipped));
                            }
                            if let Some(judged) = judged {
                                done = format!("{done}\n{}", doubt::notice(&segments, judged));
                            }
                            if s.drop_frames {
                                done += &match delete_frames(&v) {
                                    Ok(freed) => format!(
                                        "\n준비용 화면 그림 {:.0}MB를 지웠습니다.",
                                        (freed as f64 / 1e6).ceil()
                                    ),
                                    Err(e) => {
                                        format!("\n준비용 화면 그림을 지우지 못했습니다: {e:#}")
                                    }
                                };
                            }
                            tx.send(Event::Rows(segments.clone()))?;
                            if let Some(client) = translator {
                                if client.is_local() {
                                    worker = None;
                                    tx.send(Event::Device(MODEL_LEFT.into()))?;
                                }
                                tx.send(Event::Info(format!("{done}\n번역하는 중…")))?;
                                let notice = translate(&client, &segments, None, &tx, &cancel);
                                done += &format!("\n{notice}");
                            }
                            tx.send(Event::Info(done))?;
                        }
                        _ => unreachable!(),
                    }
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            // Loading takes long, so only a failed worker is dropped, not one that was idle
            // while a file could not be opened or saved.
            if worker.as_ref().is_some_and(|w| !w.usable()) {
                worker = None;
            }
            if needs_model && worker.is_none() {
                let _ = tx.send(Event::Device(
                    "OCR 작업이 종료됐습니다. 모델을 다시 준비해 재시도할 수 있습니다.".into(),
                ));
            }
            let _ = tx.send(if cancel.load(Ordering::Relaxed) {
                Event::Info("작업을 취소했습니다.".into())
            } else {
                Event::Error(format!("{e:#}"))
            });
        }
        let _ = tx.send(Event::Done);
    }
}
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
/// The name of a model in the narrow column of the table.
fn short_model(id: &str) -> &str {
    match id {
        MODEL => "Manga OCR",
        PADDLE_MODEL => "Paddle 1.6",
        PADDLE_MANGA_MODEL => "Paddle 만화",
        HAYAI_MODEL => "Hayai OCR",
        other => other.rsplit('/').next().unwrap_or(other),
    }
}
/// A time in seconds, shown shorter than it is kept.
fn time_cell(ui: &mut egui::Ui, time: &mut f64) {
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
struct Widths {
    usual: u16,
    /// Counts for all subtitles, so that none can have its own.
    all: Option<u16>,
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
enum AccentEdit {
    Recolor(TextColors, TextColors),
    Remove(usize),
    Add(std::ops::Range<usize>),
}
/// Lists the emphasised words of a row below its text.
fn accent_cell(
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
                        ui.small(egui::RichText::new(format!("{} (문구에 없음)", accent.text)).color(ui.visuals().warn_fg_color))
                            .on_hover_text("문구가 바뀌어 저장할 때 이 색을 넣지 않습니다. 위 칸에서 글자를 드래그해 고른 뒤 ‘고른 글자 강조’를 누르세요.");
                    }
                    if ui.small_button("×").on_hover_text("이 강조색 지우기").clicked() {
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
fn selected_words(ui: &egui::Ui, id: egui::Id, text: &str) -> Option<std::ops::Range<usize>> {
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
/// The subtitle over the video, with emphasised words in their own colours. With a border width
/// only the words with that outline show, in its colour, to be drawn around the letters.
fn overlay_text(
    rows: &[Segment],
    time: f64,
    lane: SubtitleLane,
    font: &egui::FontId,
    borders: &ass::Borders,
    border: Option<f32>,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    for row in shown(rows, time, lane) {
        let format = |accent: Option<usize>| {
            let own = accent.map(|i| row.accents[i].colors).or(row.colors);
            let own = own.unwrap_or_default();
            let [r, g, b] = if border.is_some() {
                own.outline
            } else {
                own.fill
            };
            let hidden = border.is_some_and(|b| b != borders.of(row, accent));
            egui::TextFormat {
                font_id: font.clone(),
                color: if hidden {
                    egui::Color32::TRANSPARENT
                } else {
                    egui::Color32::from_rgb(r, g, b)
                },
                ..Default::default()
            }
        };
        if !job.is_empty() {
            job.append("\n", 0., format(None));
        }
        for (range, accent) in color::spans(&row.text, &row.accents) {
            job.append(&row.text[range], 0., format(accent));
        }
    }
    job
}
fn shown(rows: &[Segment], time: f64, lane: SubtitleLane) -> impl Iterator<Item = &Segment> {
    rows.iter()
        .filter(move |r| r.lane == lane && r.start <= time && time < r.end)
}
/// Shows both colours of a row and returns them when edited.
fn color_cell(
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
fn family(font: &Font) -> egui::FontFamily {
    match font.data {
        Some(_) => egui::FontFamily::Name(font.id.into()),
        None => egui::FontFamily::Proportional,
    }
}
/// The fonts for subtitles, each followed by the usual ones for what it does not have.
fn add_subtitle_fonts(fonts: &mut egui::FontDefinitions, own: &[&'static Font]) {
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
            Err(e) => (
                Settings::default(),
                Some(format!("설정 파일 {SETTINGS}을 읽지 못해 기본 설정으로 시작했습니다. 파일을 고쳐 다시 실행하거나 ‘설정 저장’으로 새로 만드세요. 원래 파일은 settings.bak으로 남겨 둡니다.\n{e:#}")),
            ),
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
    fn set_dual(&mut self, enabled: bool) {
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
    fn start_regions(&mut self) {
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
    fn save_presets(&mut self, done: String) {
        self.status = match self.presets.save(regions::FILE.as_ref()) {
            Ok(()) => done,
            Err(e) => {
                format!("영역을 파일로 저장하지 못했습니다. 이번 실행에서만 쓸 수 있습니다: {e}")
            }
        };
    }
    /// The list of stored areas. Picking one uses it for this and every following video.
    fn preset_picker(&mut self, ui: &mut egui::Ui) {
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
                if ui.selectable_label(current.is_none(), "없음 · 기본 위치").clicked() {
                    picked = Some(None);
                }
                for p in self.presets.all() {
                    let kind = if p.tracks.len() == 2 { " · 좌우" } else { "" };
                    let used = current.is_some_and(|c| c.name == p.name);
                    if ui.selectable_label(used, format!("{}{kind}", p.name)).clicked() {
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
    fn presets_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(!self.busy, |ui| {
            if !self.presets.all().is_empty() {
                ui.horizontal(|ui| {
                    ui.label("저장한 영역");
                    self.preset_picker(ui);
                    let Some(name) = self.presets.current().map(|p| p.name.clone()) else {
                        return;
                    };
                    if ui
                        .button("지우기")
                        .on_hover_text("목록에서만 지웁니다. 지금 화면의 영역은 그대로이므로 바로 다시 저장할 수 있습니다.")
                        .clicked()
                    {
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
                    .button(if known { "덮어쓰기" } else { "영역 저장" })
                    .on_hover_text("지금 지정한 자막 영역을 이 이름으로 저장합니다. 좌우 두 영역은 함께 저장됩니다.");
                if save.clicked() || entered {
                    let name = self.presets.store(&self.preset_name, self.tracks());
                    self.save_presets(format!("자막 영역을 ‘{name}’으로 저장했습니다. 앞으로 여는 영상에도 적용됩니다."));
                    self.preset_name = name;
                }
            });
        });
    }
    fn tracks(&self) -> Vec<RegionTrack> {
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
    fn regions_ui(&mut self, ui: &mut egui::Ui) {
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
                ui.small(
                    "선택한 영역을 영상에서 드래그하세요. 시험 인식은 선택한 쪽만, 전체 추출은 양쪽을 처리합니다. 저장 위치: 왼쪽 아래 / 오른쪽 아래.",
                );
            }
        });
    }
    fn set_image(&mut self, ctx: &egui::Context, rgb: image::RgbaImage) {
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [rgb.width() as usize, rgb.height() as usize],
            rgb.as_raw(),
        );
        if let Some(texture) = self.texture.as_mut() {
            texture.set(image, egui::TextureOptions::LINEAR);
        } else {
            self.texture = Some(ctx.load_texture("video", image, egui::TextureOptions::LINEAR));
        }
    }
    fn seek_to(&mut self, time: f64, play: bool) {
        if let Some(video) = self.video.clone() {
            self.time = time.clamp(0., (video.duration - 0.001).max(0.));
            self.playing = play;
            self.player_loaded = true;
            self.player
                .load(video, self.settings.clone(), self.time, !play, self.volume);
            self.playback_status = "재생할 장면을 준비하는 중…".into();
        }
    }
    fn stop_playback(&mut self) {
        self.player.stop();
        self.player_loaded = false;
        self.playing = false;
        self.scrubbing = false;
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
    fn actions_ui(&mut self, ui: &mut egui::Ui) {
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
                            self.status = format!("{e:#}\n번역 없이 추출하려면 ‘추출이 끝나면 바로 번역’을 끄세요.")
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
    fn settings_ui(&mut self, ui: &mut egui::Ui) {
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
            ui.checkbox(&mut self.settings.fast,"완전히 같은 이미지 바로 재사용");guide::hint(ui,"reuse",self.show_setting_help);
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
    /// Applies a colour edited in one row, to the whole selection if that row belongs to it.
    fn recolor(&mut self, index: usize, colors: Option<TextColors>) {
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
    fn edit_accent(&mut self, index: usize, edit: AccentEdit) {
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
    fn edited_with(&self, index: usize) -> Vec<usize> {
        if self.selected_rows.contains(&index) {
            self.selected_rows.iter().copied().collect()
        } else {
            vec![index]
        }
    }
    fn table_changed(&mut self) {
        self.table.changed();
        self.recolored.clear();
    }
    fn delete_rows(&mut self, gone: BTreeSet<usize>) {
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
    fn import_results(&mut self) {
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
    fn save_results(&mut self) {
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
    fn toggle_play(&mut self, duration: f64) {
        if self.playing {
            self.player.pause(true);
            self.playing = false;
        } else if self.time + 0.05 >= duration {
            // Less than two pictures are left: nothing to see but the end.
            self.seek_to(0., true);
        } else if self.player_loaded {
            self.player.pause(false);
            self.playing = true;
        } else {
            self.seek_to(self.time, true);
        }
    }
    fn results_toolbar(&mut self, ui: &mut egui::Ui) {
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
    /// Font and size of an ASS file.
    fn look_ui(&mut self, ui: &mut egui::Ui) {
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
                        let name = egui::RichText::new(font.name).family(family(font)).size(13. / font.letter());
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
                .selected_text(if same { "모두 같게" } else { "원본대로" })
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
            if ui
                .button("내 폰트 폴더")
                .on_hover_text("직접 받은 TTF나 OTF 폰트를 이 폴더에 넣고 앱으로 돌아오면 목록 위쪽 ‘내 폰트’에 나옵니다. 압축 파일은 풀어서 넣으세요.")
                .clicked()
            {
                if let Err(e) = self.open_font_folder() {
                    self.status = format!("폰트 폴더를 열지 못했습니다: {e}");
                }
            }
            if self.look.font.is_some() && chosen.is_none() {
                ui.colored_label(ui.visuals().warn_fg_color, "고른 폰트 파일이 없어 자동을 씁니다.");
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
    fn widths(&self) -> Widths {
        Widths {
            usual: color::usual_width(&self.rows).unwrap_or(ass::USUAL_WIDTH),
            all: self.look.border(),
        }
    }
    fn save_look(&self) -> std::io::Result<()> {
        if self.keep_looks {
            theme::save_look(&self.look)?;
        }
        Ok(())
    }
    fn results_ui(&mut self, ui: &mut egui::Ui) {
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
}
impl eframe::App for Studio {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.draw(ctx);
    }
}
impl Studio {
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
    /// Whether there are other fonts in the folder than before.
    fn read_fonts(&mut self) -> bool {
        let changed =
            !self.font_folder.as_os_str().is_empty() && self.own_files.refresh(&self.font_folder);
        if changed {
            self.own_fonts = self.own_files.fonts();
        }
        changed
    }
    fn use_fonts(&self, ctx: &egui::Context) {
        let mut fonts = self.usual_fonts.clone();
        add_subtitle_fonts(&mut fonts, &self.own_fonts);
        ctx.set_fonts(fonts);
    }
    /// The font of the subtitles as they are now.
    fn font(&self) -> &'static Font {
        self.look.font(&self.own_fonts, &self.rows)
    }
    fn open_font_folder(&self) -> std::io::Result<()> {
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
    fn pages(&mut self, ctx: &egui::Context) {
        if self.batch.active && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.batch.request_close();
            self.status = "현재 영상의 자막을 저장한 뒤 프로그램을 종료합니다.".into();
        }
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
        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(v) = self.video.clone() {
                ui.label(format!(
                    "{} | {} × {} | {:.2}초",
                    v.path.display(),
                    v.width,
                    v.height,
                    v.duration
                ));
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button(if self.playing { "일시정지" } else { "재생" })
                        .on_hover_text("스페이스바로도 재생하고 멈출 수 있습니다. 글자를 입력하는 중에는 띄어쓰기로 들어갑니다.")
                        .clicked()
                    {
                        self.toggle_play(v.duration);
                    }
                    if ui.button("정지").clicked() {
                        self.seek_to(0., false);
                    }
                    if ui.button("-5초").on_hover_text("왼쪽 방향키").clicked() {
                        self.seek_to(self.time - 5., self.playing);
                    }
                    if ui.button("+5초").on_hover_text("오른쪽 방향키").clicked() {
                        self.seek_to(self.time + 5., self.playing);
                    }
                    ui.label(format!(
                        "{} / {}",
                        timestamp(self.time).replace(',', "."),
                        timestamp(v.duration).replace(',', ".")
                    ));
                    ui.checkbox(&mut self.show_subtitles, "추출 자막 표시");
                    if ui
                        .add(egui::Slider::new(&mut self.volume, 0.0..=1.0).text("음량"))
                        .changed()
                    {
                        self.player.volume(self.volume);
                    }
                });
                let mut target = self.time;
                let timeline = ui
                    .scope(|ui| {
                        ui.spacing_mut().slider_width = (ui.available_width() - 180.).max(100.);
                        ui.add(
                            egui::Slider::new(&mut target, 0.0..=v.duration)
                                .text("재생 위치 (초)"),
                        )
                    })
                    .inner;
                if timeline.drag_started() {
                    self.scrubbing = true;
                    self.player.pause(true);
                }
                if timeline.changed() {
                    self.time = target;
                }
                if timeline.drag_stopped() || timeline.changed() && !timeline.dragged() {
                    self.scrubbing = false;
                    self.seek_to(target, self.playing);
                }
                ui.small(&self.playback_status);
                if let Some(tex) = &self.texture {
                    let available = ui.available_size();
                    let aspect = tex.size_vec2();
                    let scale = (available.x / aspect.x)
                        .min((available.y - 60.).max(1.) / aspect.y)
                        .max(0.001);
                    let size = aspect * scale;
                    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::drag());
                    ui.painter().image(
                        tex.id(),
                        rect,
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                        egui::Color32::WHITE,
                    );
                    if self.show_subtitles {
                        let borders=ass::Borders::new(&self.rows,&self.look);
                        let font=self.font();
                        for lane in [SubtitleLane::Single,SubtitleLane::Left,SubtitleLane::Right] {
                            let bounds=match lane {
                                SubtitleLane::Single=>rect,
                                SubtitleLane::Left=>egui::Rect::from_min_max(rect.min,egui::pos2(rect.center().x,rect.bottom())),
                                SubtitleLane::Right=>egui::Rect::from_min_max(egui::pos2(rect.center().x,rect.top()),rect.max),
                            };
                            // Drawn like the ASS file: centred lines and an outline of the same proportion.
                            let size=(rect.width()/45.).clamp(12.,26.)*self.look.size()/ass::FONT;
                            let font_id=egui::FontId::new(size,family(font));
                            let layout=|border|{
                                let mut job=overlay_text(&self.rows,self.time,lane,&font_id,&borders,border);
                                job.wrap.max_width=(bounds.width()-24.).max(1.);
                                job.halign=egui::Align::Center;
                                ui.fonts(|fonts|fonts.layout_job(job))
                            };
                            let letters=layout(None);
                            if letters.is_empty(){continue;}
                            let painter=ui.painter().with_clip_rect(bounds);
                            let pos=egui::pos2(bounds.center().x,(rect.bottom()-letters.size().y-12.).max(rect.top()));
                            let mut widths:Vec<f32>=shown(&self.rows,self.time,lane)
                                .flat_map(|row|std::iter::once(None).chain((0..row.accents.len()).map(Some)).map(|a|borders.of(row,a)))
                                .collect();
                            widths.sort_by(|a,b|b.total_cmp(a));
                            widths.dedup();
                            for width in widths.into_iter().filter(|w|*w>0.) {
                                let outline=layout(Some(width));
                                // The inner ring closes the gap that thin strokes would leave.
                                for step in 0..32 {
                                    let reach=font.outline(width,size)*if step%2==0{1.}else{0.5};
                                    let around=egui::Vec2::angled(step as f32*std::f32::consts::TAU/32.)*reach;
                                    painter.galley(pos+around,outline.clone(),egui::Color32::BLACK);
                                }
                            }
                            painter.galley(pos,letters,egui::Color32::WHITE);
                        }
                    }
                    if self.dual_regions {
                        let other=egui::Rect::from_min_size(egui::pos2(rect.left()+self.other_region.x*rect.width(),rect.top()+self.other_region.y*rect.height()),egui::vec2(self.other_region.w*rect.width(),self.other_region.h*rect.height()));
                        let color=if self.selected_region==0 {egui::Color32::LIGHT_BLUE}else{egui::Color32::LIGHT_GREEN};
                        ui.painter().rect_stroke(other,0.,egui::Stroke::new(1_f32,color.gamma_multiply(0.65)),egui::StrokeKind::Inside);
                        ui.painter().text(other.min+egui::vec2(5.,3.),egui::Align2::LEFT_TOP,if self.selected_region==0 {"오른쪽"}else{"왼쪽"},egui::FontId::proportional(13.),color);
                    }
                    let active_color=if self.dual_regions && self.selected_region==1 {egui::Color32::LIGHT_BLUE}else{egui::Color32::LIGHT_GREEN};
                    let r = egui::Rect::from_min_size(
                        egui::pos2(
                            rect.left() + self.region.x * rect.width(),
                            rect.top() + self.region.y * rect.height(),
                        ),
                        egui::vec2(self.region.w * rect.width(), self.region.h * rect.height()),
                    );
                    ui.painter().rect_stroke(
                        r,
                        0.,
                        egui::Stroke::new(2_f32, active_color),
                        egui::StrokeKind::Inside,
                    );
                    ui.painter()
                        .circle_filled(r.max, 5., active_color);
                    if self.dual_regions {ui.painter().text(r.min+egui::vec2(5.,3.),egui::Align2::LEFT_TOP,if self.selected_region==0 {"왼쪽 · 선택됨"}else{"오른쪽 · 선택됨"},egui::FontId::proportional(13.),active_color);}
                    if !self.busy && !self.playing {
                        if response.drag_started() {
                            if let Some(p) = response.interact_pointer_pos() {
                                let mode = if p.distance(r.max) < 16. {
                                    2
                                } else if r.contains(p) {
                                    1
                                } else {
                                    0
                                };
                                self.drag = Some((p, self.region, mode));
                            }
                        }
                        if response.dragged() {
                            if let (Some((origin, old, mode)), Some(p)) =
                                (self.drag, response.interact_pointer_pos())
                            {
                                let p = p.clamp(rect.min, rect.max);
                                let share = |p: egui::Pos2| {
                                    let p = (p - rect.min) / rect.size();
                                    (p.x, p.y)
                                };
                                let (from, to) = (share(origin), share(p));
                                let (dx, dy) = (to.0 - from.0, to.1 - from.1);
                                // A click, or a line, is not meant as a new area.
                                let drawn = (p - origin).abs().min_elem() >= 6.;
                                self.region = match mode {
                                    1 => old.moved(dx, dy),
                                    2 => old.resized(dx, dy),
                                    _ if drawn => Region::between(from, to),
                                    _ => old,
                                };
                            }
                        }
                        if response.drag_stopped() {
                            self.drag = None;
                        }
                    }
                    ui.small(
                        "일시정지 후 조정: 영역 밖 드래그 → 새 지정 / 안쪽 → 이동 / 우측 하단 손잡이 → 크기 변경",
                    );
                    ui.label(format!(
                        "원본 기준 자막 영역: x={} / y={} / 가로={} / 세로={} 픽셀",
                        (self.region.x * v.width as f32) as u32,
                        (self.region.y * v.height as f32) as u32,
                        (self.region.w * v.width as f32) as u32,
                        (self.region.h * v.height as f32) as u32
                    ));
                }
            } else {
                ui.centered_and_justified(|ui| {
                    ui.vertical_centered(|ui|{ui.heading("영상을 열거나 이곳으로 끌어오세요");ui.label("처음 사용한다면 상단 사용 안내에서 순서와 설정 설명을 확인하세요.");if ui.button("사용 안내 열기").clicked(){self.guide_open=true;}});
                });
            }
        });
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
    #[test]
    fn the_model_in_use_is_told_from_the_usual_one() {
        let worker = include_str!("../worker/backends.py");
        let told = |adapter: &str| {
            assert!(worker.contains(&format!("\"adapter\": \"{adapter}\"")));
            tuned(&serde_json::json!({ "inference": { "adapter": adapter } }))
        };
        assert!(told("manga-subtitle-v1").contains("직접 학습시킨 모델로"));
        assert!(told("manga-v1").contains("기본 CPT"));
        let paddle = serde_json::json!({"inference": {"adapter": "paddle-vl-1.8-manga-v1"}});
        assert_eq!(tuned(&paddle), "");
        assert_eq!(tuned(&serde_json::Value::Null), "");
    }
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
    use egui::{pos2, vec2, Event as Input, PointerButton, Pos2};
    /// Runs one job and returns the process id of the model it reported, its device notes
    /// and whether it failed.
    fn run(tx: &Sender<Job>, rx: &Receiver<Event>, job: Job) -> (Option<u64>, Vec<String>, bool) {
        tx.send(job).unwrap();
        let (mut pid, mut device, mut failed) = (None, vec![], false);
        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap() {
                Event::Details(s) => {
                    let info: serde_json::Value = serde_json::from_str(&s).unwrap();
                    pid = info["pid"].as_u64();
                }
                Event::Device(s) => device.push(s),
                Event::Error(_) => failed = true,
                Event::Done => return (pid, device, failed),
                _ => {}
            }
        }
    }
    #[test]
    fn an_unrelated_error_keeps_the_loaded_model() {
        let (tx, jobs) = mpsc::channel();
        let (events, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || service(jobs, events, Default::default()));
        let good = Settings {
            worker: "tests/fake_worker.py".into(),
            ..Default::default()
        };
        let (loaded, _, failed) = run(&tx, &rx, Job::Init(good.clone()));
        assert!(loaded.is_some() && !failed);
        for job in [
            Job::Import("missing.json".into()),
            Job::Open("missing.mp4".into(), good.clone()),
            Job::Export(
                "missing-folder/out.srt".into(),
                vec![],
                &font::FONTS[0],
                Look::default(),
            ),
        ] {
            let (_, device, failed) = run(&tx, &rx, job);
            assert!(failed);
            assert!(device.is_empty(), "the model is still there");
        }
        assert_eq!(run(&tx, &rx, Job::Init(good.clone())).0, loaded);
        // A model that cannot start is reported as gone.
        let bad = Settings {
            worker: "missing_worker.py".into(),
            ..good.clone()
        };
        let (_, device, failed) = run(&tx, &rx, Job::Init(bad));
        assert!(failed && device.len() == 1);
        let (again, ..) = run(&tx, &rx, Job::Init(good.clone()));
        assert_ne!(again, loaded);
        // One that ended while nothing was to do is replaced without a failure in between.
        let pid = again.unwrap().to_string();
        let mut kill = if cfg!(windows) {
            let mut kill = command("taskkill");
            kill.args(["/F", "/T", "/PID"]);
            kill
        } else {
            command("kill")
        };
        assert!(kill.arg(&pid).status().unwrap().success());
        thread::sleep(std::time::Duration::from_millis(300));
        let (next, device, failed) = run(&tx, &rx, Job::Init(good));
        assert!(!failed && next.is_some() && next != again);
        assert_eq!(device.len(), 1, "{device:?}");
        drop(tx);
        thread.join().unwrap();
    }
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
