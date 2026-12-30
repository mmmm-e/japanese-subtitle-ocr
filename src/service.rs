//! The thread that does everything that takes long: one job after the other, telling the window
//! about each step.
use super::SETTINGS;
use japanese_subtitle_ocr::{
    font::{Font, Look},
    regions::RegionTrack,
    *,
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender},
        Arc,
    },
};

pub(super) enum Job {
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
pub(super) enum Event {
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
        Some("manga-v1") => "\n기본 CPT로 읽습니다. 학습시킨 세로 자막 모델은 models/manga-ocr-cpt-subtitle 폴더에 없습니다.",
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
/// Does one job after the other until the program ends.
pub(super) fn service(rx: Receiver<Job>, tx: Sender<Event>, cancel: Arc<AtomicBool>) {
    let mut service = Service {
        tx,
        cancel,
        worker: None,
        signature: String::new(),
    };
    for job in rx {
        if matches!(job, Job::Quit) {
            return;
        }
        service.run(job);
        let _ = service.tx.send(Event::Done);
    }
}
struct Service {
    tx: Sender<Event>,
    cancel: Arc<AtomicBool>,
    /// The model, once one was needed.
    worker: Option<Worker>,
    /// The settings it was started with.
    signature: String,
}
impl Service {
    /// Does a job and tells how it failed, if it did.
    fn run(&mut self, job: Job) {
        let needs_model = matches!(
            &job,
            Job::Init(..) | Job::Test(..) | Job::Run(..) | Job::Batch(..)
        );
        let result = self.work(job);
        if let Err(e) = result {
            // Loading takes long, so only a failed worker is dropped, not one that was idle
            // while a file could not be opened or saved.
            if self.worker.as_ref().is_some_and(|w| !w.usable()) {
                self.worker = None;
            }
            if needs_model && self.worker.is_none() {
                let _ = self.tx.send(Event::Device(
                    "OCR 작업이 종료됐습니다. 모델을 다시 준비해 재시도할 수 있습니다.".into(),
                ));
            }
            let _ = self.tx.send(if self.cancel.load(Ordering::Relaxed) {
                Event::Info("작업을 취소했습니다.".into())
            } else {
                Event::Error(format!("{e:#}"))
            });
        }
    }
    fn work(&mut self, job: Job) -> anyhow::Result<()> {
        match job {
            Job::PickBatchFolder(input) => {
                let path = rfd::FileDialog::new()
                    .set_title(if input {
                        "하위 영상을 검색할 입력 폴더"
                    } else {
                        "자막을 저장할 출력 폴더"
                    })
                    .pick_folder();
                self.tx.send(Event::BatchFolder(input, path))?;
            }
            Job::ScanBatch(input, output, format) => {
                let plan = batch::scan(&input, &output, format, &self.cancel)?;
                self.tx.send(Event::Info(plan.notice()))?;
                self.tx.send(Event::BatchPlan(plan))?;
            }
            Job::Batch(request, stop) => self.batch(&request, &stop)?,
            Job::Merge(rows) => {
                let report = temporal::merge_repeated_segments(&rows, &self.cancel)?;
                self.tx.send(Event::Info(format!(
                    "연속 중복 정리 완료: {}개 → {}개. 후보가 다른 {}개 구간은 검토하세요. 이미지 근거를 확보하지 못한 경우는 자동 통합하지 않았습니다.",
                    rows.len(),
                    report.segments.len(),
                    report.uncertain
                )))?;
                self.tx.send(Event::Rows(report.segments))?;
            }
            Job::Colors(mut rows) => {
                color::colorize(&mut rows, color::stored_pictures, &self.cancel)?;
                let found = rows.iter().filter(|r| r.colors.is_some()).count();
                self.tx.send(Event::Info(format!(
                    "자막 {}개 중 {found}개에 색이 있습니다. 색이 다르면 표에서 직접 고치세요.",
                    rows.len()
                )))?;
                self.tx.send(Event::Rows(rows))?;
            }
            Job::Doubts(mut rows) => {
                let judged =
                    color::examine(&mut rows, color::stored_pictures, false, true, &self.cancel)?;
                self.tx.send(Event::Info(doubt::notice(&rows, judged)))?;
                self.tx.send(Event::Rows(rows))?;
            }
            Job::MergeSelected(rows, selected) => {
                let result = temporal::merge_selected_segments(&rows, &selected)?;
                self.tx.send(Event::Info("선택한 행을 합쳤습니다. 문구가 다르면 인식 후보에서 대표 문구를 고르거나 직접 수정하세요. 되돌리기도 가능합니다.".into()))?;
                self.tx.send(Event::Rows(result))?;
            }
            Job::Translate(client, rows, chosen) => {
                if client.is_local() && self.worker.take().is_some() {
                    self.tx.send(Event::Device(MODEL_LEFT.into()))?;
                }
                self.tx
                    .send(Event::Info(format!("{}로 번역하는 중…", client.model())))?;
                let notice = translate(&client, &rows, chosen.as_deref(), &self.tx, &self.cancel);
                self.tx.send(Event::Info(notice))?;
            }
            Job::Models(client) => match client.models(&self.cancel) {
                Ok(found) => {
                    self.tx.send(Event::Info(format!(
                        "{}에서 모델 {}개를 불러왔습니다. ‘AI 번역’에서 고르세요.",
                        client.provider().label(),
                        found.len()
                    )))?;
                    self.tx.send(Event::Models(client.provider(), found))?;
                }
                Err(e) if self.cancel.load(Ordering::Relaxed) => return Err(e),
                Err(e) => self.tx.send(Event::Info(format!(
                    "모델 목록을 불러오지 못했습니다. {e:#}"
                )))?,
            },
            Job::SaveSettings(s) => {
                s.save(SETTINGS.as_ref())?;
                self.tx.send(Event::Info(
                    "설정을 저장했습니다. 다음 실행에도 유지됩니다.".into(),
                ))?;
            }
            Job::Noop => {
                self.tx.send(Event::Info("준비됨".into()))?;
            }
            Job::Open(path, s) => {
                let v = probe(&path, &s, &self.cancel)?;
                let img = preview(&v, 0., &s, &self.cancel)?;
                self.tx.send(Event::Video(v))?;
                self.tx.send(Event::Image(img))?;
                self.tx.send(Event::Info("영상을 열었습니다. 재생을 일시정지하고 초록 자막 영역을 지정한 뒤 시험 인식하세요.".into()))?;
            }
            Job::Import(path) => {
                let rows = load_results(&path)?;
                self.tx.send(Event::Rows(rows))?;
                self.tx.send(Event::Info(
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
                self.tx.send(Event::Info(done))?;
            }
            Job::Init(s) => self.model(&s)?,
            Job::Test(v, t, r, s) => {
                self.model(&s)?;
                self.test(&v, t, r, &s)?;
            }
            Job::Run(v, r, s, translator) => {
                self.model(&s)?;
                self.extract(&v, &r, &s, translator.as_deref())?;
            }
            Job::Quit => {}
        }
        Ok(())
    }
    /// Has the model of these settings ready, and tells where it runs.
    fn model(&mut self, s: &Settings) -> anyhow::Result<()> {
        let sig = s.worker_signature();
        // It may have ended by itself since the last job.
        if self.worker.as_mut().is_some_and(|w| !w.running()) {
            self.worker = None;
        }
        if self.worker.is_none() || self.signature != sig {
            self.tx.send(Event::Info(
                "모델 준비 중… 처음에는 다운로드에 몇 분 이상 걸릴 수 있습니다.".into(),
            ))?;
            self.worker = None;
            self.worker = Some(Worker::start(s, &self.cancel)?);
            self.signature = sig;
        }
        let w = self.worker.as_mut().unwrap();
        self.tx.send(Event::Device(format!(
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
        self.tx
            .send(Event::Details(serde_json::to_string_pretty(&w.info)?))?;
        self.tx.send(Event::Info(format!(
            "{} 준비 완료. 현재 영역을 먼저 시험 인식하세요.",
            model_label(&s.model)
        )))?;
        Ok(())
    }
    /// Reads the picture at one moment.
    fn test(&mut self, v: &Video, t: f64, r: Region, s: &Settings) -> anyhow::Result<()> {
        let w = self.worker.as_mut().expect("just prepared");
        let img = preview(v, t, s, &self.cancel)?;
        let crop = preprocess(r.crop(&img)?, s);
        let dir = video_cache(v)?;
        let p = dir.join("test-crop.png");
        crop.save(&p)?;
        let result = w.recognize(&p, &self.cancel)?;
        let advice = if has_failed(&result.text) {
            "\n끝까지 읽지 못했습니다. 영역을 줄이거나 Paddle이라면 출력 상한을 올려 다시 시험하세요."
        } else {
            ""
        };
        self.tx.send(Event::Info(format!(
            "시험 인식 결과\n{}{advice}\n한 장 처리: {:.0}ms | 장치 {} | 모델 커밋 {}",
            result.text, result.elapsed_ms, result.device, result.revision
        )))?;
        Ok(())
    }
    /// Reads a whole video, and has the result translated if that is wanted.
    fn extract(
        &mut self,
        v: &Video,
        r: &[RegionTrack],
        s: &Settings,
        translator: Option<&ai::Client>,
    ) -> anyhow::Result<()> {
        let w = self.worker.as_mut().expect("just prepared");
        self.tx.send(Event::Info("검사할 프레임을 준비하는 중입니다. 취소할 수 있으며 아직 인식 진행률은 0%일 수 있습니다.".into()))?;
        let frames = sample_for(v, r, s, &self.cancel)?;
        self.tx.send(Event::Info(format!(
            "{}장 인식 중 | 장치 {} | GPU {}",
            frames.len(),
            w.info["device"].as_str().unwrap_or("확인 중"),
            w.info["gpu"].as_str().unwrap_or("확인 중")
        )))?;
        let Extraction {
            segments,
            skipped,
            judged,
            fitted,
        } = extract_tracks(v, &frames, r, s, w, &self.cancel, |p, rows| {
            let _ = self.tx.send(Event::Progress(p));
            let _ = self.tx.send(Event::Rows(rows.to_vec()));
        })?;
        let mut done = format!(
            "추출 완료: {}개 구간입니다. 재생하며 검토한 뒤 파일로 저장하세요.",
            segments.len()
        );
        match fitted {
            Some(Fitted { found, of }) if of > 0 => {
                done += &format!("\n자막이 바뀌는 시각 {of}곳 중 {found}곳을 화면에 맞췄습니다.");
            }
            None if s.fit_times => {
                done += "\n장면을 비교할 그림을 준비하지 못해 자막 시각은 맞추지 않았습니다.";
            }
            _ => {}
        }
        if !skipped.is_empty() {
            done = format!("{done}\n{}", skipped_notice(&skipped));
        }
        if let Some(judged) = judged {
            done = format!("{done}\n{}", doubt::notice(&segments, judged));
        }
        if s.drop_frames {
            done += &match delete_frames(v) {
                Ok(freed) => format!(
                    "\n준비용 화면 그림 {:.0}MB를 지웠습니다.",
                    (freed as f64 / 1e6).ceil()
                ),
                Err(e) => {
                    format!("\n준비용 화면 그림을 지우지 못했습니다: {e:#}")
                }
            };
        }
        self.tx.send(Event::Rows(segments.clone()))?;
        if let Some(client) = translator {
            if client.is_local() {
                self.worker = None;
                self.tx.send(Event::Device(MODEL_LEFT.into()))?;
            }
            self.tx.send(Event::Info(format!("{done}\n번역하는 중…")))?;
            let notice = translate(client, &segments, None, &self.tx, &self.cancel);
            done += &format!("\n{notice}");
        }
        self.tx.send(Event::Info(done))?;
        Ok(())
    }
    fn batch(&mut self, request: &batch::Request, stop: &AtomicBool) -> anyhow::Result<()> {
        // Release the interactive worker before creating a resident batch worker.
        self.worker = None;
        self.signature.clear();
        let report = batch::run(
            request,
            &self.cancel,
            stop,
            || {
                let w = Worker::start(&request.settings, &self.cancel)?;
                self.tx.send(Event::Device(format!(
                    "실제 장치: {} | {}{}",
                    w.info["device"].as_str().unwrap_or("확인 중"),
                    w.info["gpu"].as_str().unwrap_or("CPU"),
                    tuned(&w.info)
                )))?;
                self.tx
                    .send(Event::Details(serde_json::to_string_pretty(&w.info)?))?;
                Ok(Box::new(w))
            },
            |event| {
                let _ = self.tx.send(Event::BatchUpdate(event));
            },
        )?;
        let report_dir = std::path::Path::new(".cache");
        if std::fs::create_dir_all(report_dir).is_ok() {
            let _ = std::fs::write(
                report_dir.join("batch-last-report.json"),
                serde_json::to_vec_pretty(&report)?,
            );
        }
        self.tx.send(Event::Device(
            "일괄 처리 워커가 종료되었습니다. 다음 인식 요청 때 모델을 다시 준비합니다.".into(),
        ))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread};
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
    #[test]
    fn an_extraction_tells_about_the_times_it_corrected() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("clip.mkv");
        let mut cmd = command("ffmpeg");
        cmd.args(["-v", "error", "-f", "lavfi", "-i"])
            .arg("testsrc=size=160x90:rate=12:duration=1.5")
            .args(["-c:v", "ffv1"])
            .arg(&path);
        assert!(cmd.status().unwrap().success());
        let s = Settings {
            worker: "tests/fake_worker.py".into(),
            ..Default::default()
        };
        let v = probe(&path, &s, &AtomicBool::new(false)).unwrap();
        let (tx, jobs) = mpsc::channel();
        let (events, rx) = mpsc::channel();
        let thread = thread::spawn(move || service(jobs, events, Default::default()));
        let whole = RegionTrack {
            lane: SubtitleLane::Single,
            region: Region::default(),
        };
        tx.send(Job::Run(v, vec![whole], s, None)).unwrap();
        let mut told = String::new();
        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap() {
                Event::Info(s) => told = s,
                Event::Error(e) => panic!("{e}"),
                Event::Done => break,
                _ => {}
            }
        }
        // Every picture reads differently here, so there are times in between.
        assert!(told.contains("자막이 바뀌는 시각 "), "{told}");
        drop(tx);
        thread.join().unwrap();
    }
}
