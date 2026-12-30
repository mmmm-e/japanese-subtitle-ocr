//! Drives the whole app without a window: input goes in, and what happened to its state and to
//! the text on the screen is checked.
use super::{table::TEXT_WIDTH, *};
use egui::{pos2, vec2, Event as Input, Key, Modifiers, PointerButton, Pos2};
use japanese_subtitle_ocr::color::TextColors;
use std::time::{Duration, Instant};

#[path = "../tests/common/ai.rs"]
mod fake;

struct Gui {
    ctx: egui::Context,
    app: Studio,
    shapes: Vec<egui::epaint::ClippedShape>,
    /// How long the window may rest now.
    pause: Duration,
    now: f64,
    size: egui::Vec2,
    focused: bool,
}
impl Gui {
    fn new() -> Self {
        let mut app = Studio::build(
            Settings::default(),
            Presets::default(),
            theme::Palette::load(),
        );
        // The sample videos beep.
        app.volume = 0.;
        let mut gui = Self {
            ctx: egui::Context::default(),
            app,
            shapes: vec![],
            pause: Duration::ZERO,
            now: 0.,
            size: vec2(1440., 920.),
            focused: true,
        };
        gui.app.use_fonts(&gui.ctx);
        gui.rest(2);
        gui
    }
    fn frame(&mut self, events: Vec<Input>) {
        self.now += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.now),
            events,
            focused: self.focused,
            ..Default::default()
        };
        let app = &mut self.app;
        let output = self.ctx.run(input, |ctx| app.draw(ctx));
        self.pause = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        self.shapes = output.shapes;
    }
    fn rest(&mut self, frames: usize) {
        (0..frames).for_each(|_| self.frame(vec![]));
    }
    fn button(&mut self, at: Pos2, pressed: bool) {
        self.frame(vec![Input::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    }
    /// Pressed at the first place, moved over the others and released at the last.
    fn drag(&mut self, path: &[Pos2]) {
        self.frame(vec![Input::PointerMoved(path[0])]);
        self.button(path[0], true);
        for &at in &path[1..] {
            self.frame(vec![Input::PointerMoved(at)]);
        }
        self.button(path[path.len() - 1], false);
        self.rest(1);
    }
    fn click(&mut self, at: Pos2) {
        self.drag(&[at]);
    }
    /// The middle of a text on the screen, unless it is hidden behind an edge.
    fn seen(&self, text: &str) -> Option<Pos2> {
        fn look(shape: &egui::Shape, text: &str) -> Option<Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()).center())
                }
                egui::Shape::Vec(all) => all.iter().find_map(|s| look(s, text)),
                _ => None,
            }
        }
        let found = |s: &egui::epaint::ClippedShape| {
            look(&s.shape, text).filter(|at| s.clip_rect.contains(*at))
        };
        self.shapes.iter().find_map(found)
    }
    fn find(&self, text: &str) -> Pos2 {
        self.seen(text)
            .unwrap_or_else(|| panic!("no {text:?} on screen"))
    }
    /// Turns the wheel over the table.
    fn wheel(&mut self, by: f32) {
        let over = pos2(300., self.size.y - 60.);
        self.frame(vec![Input::PointerMoved(over)]);
        self.frame(vec![Input::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., by),
            modifiers: Modifiers::NONE,
        }]);
        self.rest(12);
    }
    fn press(&mut self, text: &str) {
        self.click(self.find(text));
    }
    fn key(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            self.frame(vec![Input::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
    }
    fn wait(&mut self, what: &str, done: impl Fn(&Studio) -> bool) {
        let start = Instant::now();
        while !done(&self.app) {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{what}: {} / {} / {}",
                self.app.status,
                self.app.playback_status,
                self.app.diagnostic_details
            );
            self.rest(1);
            thread::sleep(Duration::from_millis(5));
        }
        self.rest(1);
    }
    fn open(&mut self, path: &str) {
        let settings = self.app.settings.clone();
        self.app.submit(Job::Open(path.into(), settings));
        self.wait("open", |a| !a.busy);
        assert!(self.app.video.is_some(), "{}", self.app.diagnostic_details);
    }
    fn texts(&self) -> Vec<&str> {
        self.app.rows.iter().map(|r| r.text.as_str()).collect()
    }
}
fn rows(texts: &[&str]) -> Vec<Segment> {
    let row = |(i, text): (usize, &&str)| {
        serde_json::from_value(serde_json::json!({
            "start": i, "end": i + 1, "text": text, "model": "m", "revision": "r",
            "review": false, "frame": format!("f{i}"), "crop": format!("c{i}"),
            "elapsed_ms": 0., "confidence": null, "observations": 1
        }))
        .unwrap()
    };
    texts.iter().enumerate().map(row).collect()
}
const VIDEO: &str = "fixtures/재생 audio test.mp4";
const OTHER: &str = "fixtures/일본어 test.mp4";

#[test]
fn a_click_on_the_video_keeps_the_area() {
    let mut gui = Gui::new();
    gui.open(VIDEO);
    let area = |gui: &Gui| {
        let r = gui.app.region;
        [r.x, r.y, r.w, r.h]
    };
    let before = area(&gui);
    // Outside the area, where a drag would draw a new one.
    let at = pos2(300., 250.);
    gui.click(at);
    assert_eq!(area(&gui), before);
    // A hand that shakes, a thin line, and a drag that comes back to where it began.
    gui.drag(&[at, at + vec2(2., 1.)]);
    gui.drag(&[at, at + vec2(200., 2.)]);
    gui.drag(&[at, at + vec2(200., 80.), at]);
    assert_eq!(area(&gui), before);
    // A real drag still draws one.
    gui.drag(&[at, at + vec2(100., 40.), at + vec2(200., 80.)]);
    let [x, y, w, h] = area(&gui);
    assert!(w > 0.1 && h > 0.1 && w < 0.5, "{x} {y} {w} {h}");
    assert!(y < before[1]);
    // And moving it by its inside starts at once.
    gui.drag(&[at + vec2(100., 40.), at + vec2(103., 40.)]);
    assert!(area(&gui)[0] > x);
}
/// What the app complains about, except that this computer has no sound device.
fn complaint(app: &Studio) -> &str {
    let text = app.diagnostic_details.as_str();
    if text.ends_with("No audio output device: NoDevice") {
        ""
    } else {
        text
    }
}
#[test]
fn the_end_of_a_video_is_no_error_and_playing_starts_over() {
    for path in [OTHER, VIDEO] {
        let mut gui = Gui::new();
        gui.open(path);
        // The first video has 6 pictures a second, so none begins shortly before its end.
        gui.key(Key::ArrowRight, Modifiers::NONE);
        gui.wait("end", |a| {
            !a.player_loaded
                || a.playback_status.contains("준비됨")
                || a.playback_status.contains("무음")
        });
        assert_eq!(complaint(&gui.app), "", "{path}");
        let end = gui.app.video.as_ref().unwrap().duration;
        assert!(gui.app.time > end - 0.2, "{path}: {}", gui.app.time);
        gui.key(Key::Space, Modifiers::NONE);
        assert!(gui.app.playing);
        gui.wait("start over", |a| a.time > 0.1 && a.time < 1.5);
        assert_eq!(complaint(&gui.app), "", "{path}");
    }
}
#[test]
fn an_opened_video_stops_the_one_that_plays() {
    let mut gui = Gui::new();
    gui.open(VIDEO);
    // The file dialog is up: the old video can still be started.
    gui.app.busy = true;
    gui.key(Key::Space, Modifiers::NONE);
    gui.wait("old video plays", |a| a.time > 0.2);
    let settings = gui.app.settings.clone();
    gui.app.tx.send(Job::Open(OTHER.into(), settings)).unwrap();
    gui.wait("open", |a| !a.busy);
    assert!(gui
        .app
        .video
        .as_ref()
        .unwrap()
        .path
        .ends_with("일본어 test.mp4"));
    assert!(!gui.app.playing && !gui.app.player_loaded);
    let until = Instant::now() + Duration::from_millis(400);
    while Instant::now() < until {
        gui.rest(1);
        assert_eq!(gui.app.time, 0., "pictures of the old video arrive");
        thread::sleep(Duration::from_millis(5));
    }
    // The picture is the one of the new video, 1000 x 160.
    assert_eq!(gui.app.texture.as_ref().unwrap().size(), [1000, 160]);
}
#[test]
fn undo_while_typing_stays_in_its_row() {
    let undo = Modifiers {
        ctrl: true,
        command: true,
        ..Default::default()
    };
    let mut gui = Gui::new();
    gui.app.rows = rows(&["一行目", "二行目", "三行目"]);
    gui.rest(2);
    gui.press("一行目");
    gui.key(Key::End, Modifiers::NONE);
    gui.frame(vec![Input::Text("！".into())]);
    // Long enough for the text box to remember the change as a step.
    gui.rest(40);
    assert_eq!(gui.texts(), ["一行目！", "二行目", "三行目"]);
    // Within the row it still works.
    gui.key(Key::Z, undo);
    assert_eq!(gui.texts(), ["一行目", "二行目", "三行目"]);
    gui.frame(vec![Input::Text("？".into())]);
    gui.rest(40);
    let typed = gui.texts()[0].to_string();
    assert!(typed.contains('？'));
    gui.app.delete_rows([0].into());
    gui.rest(1);
    gui.press("二行目");
    gui.key(Key::Z, undo);
    assert_eq!(gui.texts(), ["二行目", "三行目"], "text of the deleted row");
    // Taking the deletion back moves the rows again.
    gui.press("자막 1개 삭제 되돌리기");
    gui.rest(1);
    gui.press("二行目");
    gui.key(Key::Z, undo);
    assert_eq!(gui.texts(), [typed.as_str(), "二行目", "三行目"]);
}
#[test]
fn undoing_a_colour_takes_back_one_change_only() {
    let fill = |fill| {
        Some(TextColors {
            fill,
            ..Default::default()
        })
    };
    let (red, blue, green) = (fill([255, 0, 0]), fill([0, 0, 255]), fill([0, 255, 0]));
    let mut gui = Gui::new();
    gui.app.rows = rows(&["あ", "い", "う", "え"]);
    let paint = |gui: &mut Gui, which: [usize; 2], colors| {
        gui.app.selected_rows = which.into();
        gui.app.recolor(which[0], colors);
        gui.rest(1);
    };
    let colors = |gui: &Gui| gui.app.rows.iter().map(|r| r.colors).collect::<Vec<_>>();
    paint(&mut gui, [0, 1], red);
    paint(&mut gui, [2, 3], red);
    gui.press("색 변경 되돌리기");
    assert_eq!(colors(&gui), [red, red, None, None]);
    paint(&mut gui, [2, 3], blue);
    // Dragging in the colour picker is still one step.
    paint(&mut gui, [2, 3], green);
    gui.press("색 변경 되돌리기");
    assert_eq!(colors(&gui), [red, red, None, None]);
    gui.press("색 변경 되돌리기");
    assert_eq!(colors(&gui), [None; 4]);
}
#[test]
fn an_extraction_cleans_up_after_itself_but_not_after_a_cancelled_one() {
    let mut gui = Gui::new();
    gui.app.settings.worker = "tests/fake_worker.py".into();
    gui.app.settings.python = "python".into();
    // A copy of its own, because other tests use the cache of the fixture.
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("영상.mp4");
    std::fs::copy(OTHER, &path).unwrap();
    gui.open(path.to_str().unwrap());
    let video = gui.app.video.clone().unwrap();
    let frames = |gui: &Gui| {
        let dir = format!("frames-{}-pts-v1", gui.app.settings.fps);
        video_cache(&video).unwrap().join(dir).exists()
    };
    let settings = gui.app.settings.clone();
    sample(&video, &settings, &AtomicBool::new(false)).unwrap();
    // Cancelled before the first subtitle is read.
    gui.press("영상 전체 자막 추출");
    gui.app.cancel.store(true, Ordering::Relaxed);
    gui.wait("cancelled", |a| !a.busy);
    assert!(gui.app.rows.is_empty(), "too fast to cancel");
    // That is no failure, and nothing to look into.
    assert_eq!(gui.app.status, "작업을 취소했습니다.");
    assert!(!gui.app.diagnostic_details.contains("Cancelled"));
    assert!(frames(&gui));
    gui.press("영상 전체 자막 추출");
    gui.wait("extracted", |a| !a.busy);
    assert!(!gui.app.rows.is_empty(), "{}", gui.app.diagnostic_details);
    assert!(gui.app.status.contains("화면 그림"), "{}", gui.app.status);
    assert!(!frames(&gui));
    // The rows can still be worked on: their own pictures are there.
    assert!(gui.app.rows.iter().all(|r| r.crop.exists()));
    gui.app.settings.drop_frames = false;
    gui.press("영상 전체 자막 추출");
    gui.wait("extracted again", |a| !a.busy);
    assert!(frames(&gui) && !gui.app.status.contains("화면 그림"));
}
#[test]
fn the_text_makes_room_for_the_last_column() {
    let mut gui = Gui::new();
    gui.app.rows = rows(&["一", "二"]);
    gui.app.rows[0].model = MODEL.into();
    let mut widths = vec![];
    for width in [2400., 1440., 1300., 1240., 1080., 2400.] {
        gui.size.x = width;
        gui.rest(6);
        let fitted = gui.app.table.text_width();
        // It must come to rest instead of going back and forth.
        for _ in 0..4 {
            gui.rest(1);
            assert_eq!(gui.app.table.text_width(), fitted, "{width}");
        }
        assert!((TEXT_WIDTH.0..=TEXT_WIDTH.1).contains(&fitted));
        if fitted > TEXT_WIDTH.0 {
            let count = gui.app.rows.len();
            gui.press("삭제");
            assert_eq!(gui.app.rows.len(), count - 1, "{width}: out of reach");
            gui.press("자막 1개 삭제 되돌리기");
            assert_eq!(gui.app.rows.len(), count);
        }
        widths.push(fitted);
    }
    gui.find("Manga OCR");
    assert_eq!((widths[0], widths[5]), (TEXT_WIDTH.1, TEXT_WIDTH.1));
    assert!(
        widths.windows(2).take(4).all(|w| w[0] >= w[1]),
        "{widths:?}"
    );
    assert!(widths.contains(&TEXT_WIDTH.0), "{widths:?}");
    assert!(
        widths
            .iter()
            .any(|w| *w > TEXT_WIDTH.0 && *w < TEXT_WIDTH.1),
        "{widths:?}"
    );
}
#[test]
fn a_shortened_time_is_only_changed_by_an_edit() {
    let mut gui = Gui::new();
    gui.app.rows = rows(&["一", "二"]);
    let (start, end) = (1. / 3., 2. / 3.);
    (gui.app.rows[0].start, gui.app.rows[0].end) = (start, end);
    gui.rest(2);
    // Looked at and left again: over to the next fields, by mouse and with Enter.
    gui.press("0.33");
    gui.key(Key::Tab, Modifiers::NONE);
    gui.rest(2);
    gui.key(Key::Tab, Modifiers::NONE);
    gui.rest(2);
    gui.press("0.33");
    gui.press("추출 결과 2개");
    gui.press("0.67");
    gui.key(Key::Enter, Modifiers::NONE);
    gui.rest(2);
    let times = |gui: &Gui| (gui.app.rows[0].start, gui.app.rows[0].end);
    assert_eq!(times(&gui), (start, end));
    // One letter less, then finer than what is shown.
    gui.press("0.33");
    gui.key(Key::End, Modifiers::NONE);
    gui.key(Key::Backspace, Modifiers::NONE);
    gui.key(Key::Enter, Modifiers::NONE);
    assert_eq!(times(&gui), (0.3, end));
    gui.press("0.67");
    gui.frame(vec![Input::Text("0.625".into())]);
    gui.key(Key::Enter, Modifiers::NONE);
    gui.rest(2);
    assert_eq!(times(&gui), (0.3, 0.625));
}
#[test]
fn closing_waits_until_the_work_has_stopped() {
    let mut gui = Gui::new();
    // Long enough to be still busy with it.
    let temp = tempfile::tempdir().unwrap();
    let (short, long) = (temp.path().join("s.mp4"), temp.path().join("l.mp4"));
    let ffmpeg = |args: &[&str], out: &std::path::Path| {
        let mut cmd = command("ffmpeg");
        cmd.args(["-v", "error"]).args(args).arg(out);
        capture(cmd, &AtomicBool::new(false), Duration::from_secs(30)).unwrap();
    };
    let source = "testsrc=size=1280x720:rate=30:duration=4";
    ffmpeg(&["-f", "lavfi", "-i", source, "-c:v", "mpeg4"], &short);
    let again = ["-stream_loop", "49", "-i", short.to_str().unwrap()];
    ffmpeg(&[&again[..], &["-c", "copy"]].concat(), &long);
    gui.app.settings.worker = "tests/fake_worker.py".into();
    gui.app.settings.python = "python".into();
    gui.app.settings.fps = 5;
    gui.open(long.to_str().unwrap());
    let video = gui.app.video.clone().unwrap();
    let dir = video_cache(&video).unwrap().join("frames-5-pts-v1");
    let count = || std::fs::read_dir(&dir).map_or(0, |d| d.count());
    gui.press("영상 전체 자막 추출");
    gui.wait("pictures", |_| count() > 2);
    assert!(gui.app.busy && !dir.join("manifest.json").exists());
    let (work, start) = (gui.app.cancel.clone(), Instant::now());
    drop(gui);
    // The thread that runs FFmpeg held the other one.
    assert_eq!(Arc::strong_count(&work), 1, "still at work");
    assert!(start.elapsed() < Duration::from_secs(3));
    let left = count();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(count(), left, "FFmpeg goes on");
}
/// Rows of all heights: long texts, line breaks, emphasised words and doubts.
fn many(count: usize) -> Vec<Segment> {
    let texts: Vec<String> = (0..count)
        .map(|i| match i % 7 {
            1 => format!("row {i}\nsecond\nthird\nfourth"),
            4 => format!("row {i} {}", "long text ".repeat(i % 23)),
            // Not in the fonts of a test, which adds a note that nobody expects.
            6 => format!("row {i} 字"),
            _ => format!("row {i}"),
        })
        .collect();
    let mut rows = rows(&texts.iter().map(|t| &t[..]).collect::<Vec<_>>());
    for (i, row) in rows.iter_mut().enumerate() {
        // Unlike the start of the next row.
        row.end = row.start + 0.5;
        if i % 5 == 2 {
            let accent = color::Accent::at("row", 0..3, TextColors::default());
            row.accents = vec![accent; i % 4];
        }
        if i % 11 == 3 {
            row.doubt = Some(doubt::Doubt::OddStyle);
        }
    }
    rows
}
/// Texts of the rows that show at least their first line.
fn in_view(gui: &Gui) -> Vec<usize> {
    let rows = gui.app.rows.iter().enumerate();
    let shown = rows.filter(|(_, r)| gui.seen(&r.text).is_some());
    shown.map(|(i, _)| i).collect()
}
#[test]
fn every_row_can_be_reached_though_few_are_drawn() {
    let mut gui = Gui::new();
    gui.app.rows = many(3000);
    gui.rest(4);
    assert_eq!(in_view(&gui)[0], 0);
    gui.find("시작(초)");
    let start = Instant::now();
    gui.rest(20);
    assert!(start.elapsed() < Duration::from_secs(1), "draws too much");
    let mut seen = BTreeSet::new();
    let mut last = 0;
    for _ in 0..12 {
        let rows = in_view(&gui);
        assert!(rows.windows(2).all(|w| w[0] + 1 == w[1]), "gap: {rows:?}");
        assert!(
            rows[0] >= last && rows[0] <= last + 12,
            "jumped: {last} {rows:?}"
        );
        last = rows[0];
        seen.extend(rows);
        gui.wheel(-110.);
    }
    assert!(
        seen.len() > 12 && seen.iter().copied().eq(0..seen.len()),
        "{seen:?}"
    );
    // To the end, where the last row works like any other.
    gui.wheel(-1e6);
    gui.wheel(-1e4);
    assert_eq!(*in_view(&gui).last().unwrap(), 2999);
    let clash = |s: &egui::epaint::ClippedShape| format!("{:?}", s.shape).contains("use of");
    assert!(!gui.shapes.iter().any(clash), "two fields share a number");
    gui.press("2999.00");
    gui.frame(vec![Input::Text("5".into())]);
    gui.key(Key::Enter, Modifiers::NONE);
    assert_eq!(gui.app.rows[2999].start, 5.);
    gui.wheel(1e6);
    assert_eq!(in_view(&gui)[0], 0);
    gui.find("시작(초)");
    // Another table starts at its top again.
    gui.wheel(-5000.);
    gui.app.rows.clear();
    gui.rest(2);
    gui.app.rows = many(3000);
    gui.rest(2);
    gui.find("시작(초)");
}
#[test]
fn typing_stays_in_its_row_while_the_table_is_scrolled() {
    let mut gui = Gui::new();
    gui.app.rows = many(400);
    gui.rest(4);
    let before = gui.app.rows.clone();
    // The text of one row.
    gui.press("row 2");
    gui.key(Key::End, Modifiers::NONE);
    for by in [-300., -4000., -2000., 700.] {
        gui.wheel(by);
        gui.frame(vec![Input::Text("!".into())]);
    }
    assert_eq!(gui.app.rows[2].text, "row 2!!!!");
    // The time of another, far from the first.
    let index = in_view(&gui)[0];
    gui.press(&format!("{index}.00"));
    gui.wheel(-3000.);
    gui.frame(vec![Input::Text("7".into())]);
    gui.wheel(4000.);
    gui.wheel(1000.);
    gui.frame(vec![Input::Text("5".into())]);
    gui.key(Key::Enter, Modifiers::NONE);
    assert_eq!(gui.app.rows[index].start, 75.);
    for (i, (now, old)) in gui.app.rows.iter().zip(&before).enumerate() {
        assert!(i == 2 || now.text == old.text, "{i}: {}", now.text);
        assert!(i == index || now.start == old.start, "{i}: {}", now.start);
        assert_eq!(now.end, old.end, "{i}");
    }
}
#[test]
fn rows_of_unknown_height_do_not_make_the_view_jump() {
    let mut gui = Gui::new();
    gui.app.rows = many(900);
    gui.rest(4);
    gui.wheel(-9000.);
    // Upwards, into rows that were passed over and are only guessed.
    for step in 0..60 {
        let mark = in_view(&gui)[0];
        let text = gui.app.rows[mark].text.clone();
        let from = gui.find(&text).y;
        gui.wheel(30.);
        let to = gui.find(&text).y;
        assert!(
            (to - from - 30.).abs() < 1.5,
            "{step}: row {mark} {from} {to}"
        );
    }
    // A narrower window wraps the texts anew; the first row in view stays.
    let first = in_view(&gui)[0];
    gui.size.x = 1150.;
    gui.rest(4);
    let now = in_view(&gui)[0];
    assert!(now.abs_diff(first) <= 1, "{first} became {now}");
    // Deleting a row below the first one in view keeps that one as well.
    let count = gui.app.rows.len();
    let texts = |gui: &Gui| gui.app.rows[in_view(gui)[0]].text.clone();
    gui.size.x = 1440.;
    gui.rest(4);
    let first = texts(&gui);
    let at = gui.find("삭제") + vec2(0., 60.);
    gui.click(at);
    gui.rest(3);
    if gui.app.rows.len() < count {
        assert_eq!(texts(&gui), first);
    }
}
#[test]
fn tab_leads_beyond_the_rows_in_view() {
    let mut gui = Gui::new();
    gui.app.rows = many(60);
    gui.rest(4);
    let last = *in_view(&gui).last().unwrap();
    gui.press("row 0");
    // Without typing, which would scroll to the field.
    let below = |gui: &Gui| {
        let field = gui.ctx.memory(|m| m.focused());
        let field = field.and_then(|id| gui.ctx.read_response(id));
        field.is_some_and(|r| r.rect.top() > gui.size.y + 60.)
    };
    let mut tabs = 0;
    while !below(&gui) {
        tabs += 1;
        assert!(tabs < 300, "stuck in the rows in view");
        gui.key(Key::Tab, Modifiers::NONE);
    }
    for _ in 0..25 {
        gui.key(Key::Tab, Modifiers::NONE);
        gui.frame(vec![Input::Text("9".into())]);
        gui.rest(1);
    }
    let typed = gui.app.rows.iter().rposition(|r| r.text.ends_with('9'));
    assert!(typed.is_some_and(|i| i > last), "{last} {typed:?}");
}
#[test]
fn a_file_that_is_no_video_costs_nothing() {
    let mut gui = Gui::new();
    gui.open(OTHER);
    gui.app.rows = rows(&["一", "二", "三"]);
    gui.app.selected_rows = [0, 2].into();
    gui.app.delete_rows([1].into());
    gui.rest(1);
    let settings = gui.app.settings.clone();
    gui.app
        .submit(Job::Open("tests/fake_worker.py".into(), settings));
    gui.wait("no video", |a| !a.busy);
    assert!(gui.app.status.contains("완료하지 못했습니다"));
    assert_eq!(gui.texts(), ["一", "三"]);
    assert_eq!(gui.app.selected_rows, [0, 1].into());
    gui.press("자막 1개 삭제 되돌리기");
    assert_eq!(gui.texts(), ["一", "二", "三"]);
    // Another video does start anew.
    gui.app.delete_rows([1].into());
    gui.open(VIDEO);
    assert!(gui.app.history.label().is_none() && gui.app.rows.is_empty());
}
#[test]
fn the_chosen_format_stays_with_two_sided_subtitles() {
    let mut gui = Gui::new();
    gui.open(OTHER);
    let mut two = rows(&["一", "二"]);
    two[0].lane = SubtitleLane::Left;
    two[1].lane = SubtitleLane::Right;
    let file = tempfile::tempdir().unwrap();
    let path = file.path().join("rows.json");
    export(&path, &two).unwrap();
    assert_eq!(gui.app.export_format, 0);
    gui.app.submit(Job::Import(path.clone()));
    gui.wait("import", |a| !a.busy);
    assert!(gui.app.dual_regions);
    assert_eq!(gui.app.export_format, 3, "only ASS keeps the sides");
    gui.app.export_format = 0;
    gui.press("현재 결과 중복 정리");
    gui.wait("merge", |a| !a.busy);
    assert_eq!(gui.app.export_format, 0);
    gui.app.submit(Job::Import(path));
    gui.wait("import", |a| !a.busy);
    gui.open(VIDEO);
    assert!(gui.app.dual_regions);
    assert_eq!(gui.app.export_format, 0);
    gui.press("왼쪽·오른쪽 자막 따로 인식");
    gui.press("왼쪽·오른쪽 자막 따로 인식");
    assert_eq!(gui.app.export_format, 3, "turned on anew");
}
#[test]
fn the_translation_is_not_compared_with_another_video() {
    let mut gui = Gui::new();
    gui.open(OTHER);
    gui.app.rows = rows(&["一", "二"]);
    gui.app.translate.open = true;
    gui.rest(2);
    gui.press("자막만 전체 복사");
    assert!(gui.app.translate.copied.is_some());
    // The same video again: the copy still protects from mixing up rows.
    gui.open(OTHER);
    assert!(gui.app.translate.copied.is_some());
    gui.open(VIDEO);
    assert!(gui.app.translate.copied.is_none());
    gui.app.rows = rows(&["三", "四"]);
    for row in &mut gui.app.rows {
        row.crop = "another".into();
    }
    gui.app.translate.input = "셋\n넷".into();
    gui.rest(2);
    gui.press("2개 자막에 적용");
    assert_eq!(gui.texts(), ["셋", "넷"]);
}
#[test]
fn letting_go_of_the_slider_behind_the_guide_is_noticed() {
    let mut gui = Gui::new();
    gui.open(VIDEO);
    let y = gui.find("재생 위치 (초)").y;
    let (from, to) = (pos2(16., y), pos2(300., y));
    gui.frame(vec![Input::PointerMoved(from)]);
    gui.button(from, true);
    gui.frame(vec![Input::PointerMoved(to)]);
    let time = gui.app.time;
    assert!(gui.app.scrubbing && time > 0.1);
    gui.key(Key::F1, Modifiers::NONE);
    gui.button(to, false);
    gui.key(Key::F1, Modifiers::NONE);
    assert!(!gui.app.guide_open && !gui.app.scrubbing);
    assert!((gui.app.time - time).abs() < 0.1, "stays where it was left");
    gui.key(Key::Space, Modifiers::NONE);
    assert!(gui.app.playing);
}
#[test]
fn an_unusual_outline_is_not_changed_by_being_shown() {
    let mut gui = Gui::new();
    gui.app.rows = rows(&["一", "二", "三"]);
    let widths = [Some(452), Some(4), Some(83)];
    for (row, width) in gui.app.rows.iter_mut().zip(widths) {
        row.colors = Some(TextColors {
            width,
            ..Default::default()
        });
    }
    gui.rest(3);
    let now = |gui: &Gui| {
        gui.app
            .rows
            .iter()
            .map(|r| r.colors.unwrap().width)
            .collect::<Vec<_>>()
    };
    assert_eq!(now(&gui), widths);
    // Nor by passing through its field.
    for shown in ["45.2%", "0.4%", "8.3%"] {
        gui.press(shown);
        gui.key(Key::Tab, Modifiers::NONE);
        gui.rest(1);
    }
    assert_eq!(now(&gui), widths);
    gui.press("45.2%");
    gui.frame(vec![Input::Text("20".into())]);
    gui.key(Key::Enter, Modifiers::NONE);
    assert_eq!(now(&gui)[0], Some(200));
}
/// Font family and size of a subtitle over the video.
fn shown_with(gui: &Gui, text: &str) -> (egui::FontFamily, f32) {
    let found = gui.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == text => {
            let font = &t.galley.job.sections[0].format.font_id;
            (t.galley.job.halign == egui::Align::Center).then(|| (font.family.clone(), font.size))
        }
        _ => None,
    });
    found.unwrap_or_else(|| panic!("{text:?} is not over the video"))
}
#[test]
fn the_chosen_font_is_seen_and_saved() {
    let mut gui = Gui::new();
    gui.open("fixtures/일본어 test.mp4");
    gui.app.rows = rows(&["こんにちは"]);
    gui.rest(2);
    assert!(gui.seen("ASS 폰트").is_none(), "SRT has no font");
    gui.app.export_format = 3;
    gui.rest(2);
    gui.find("자동 · Yu Gothic");
    let (family, size) = shown_with(&gui, "こんにちは");
    assert_eq!(family, egui::FontFamily::Proportional);
    gui.app.rows[0].text = "안녕…".into();
    gui.rest(2);
    let nanum = egui::FontFamily::Name("nanum".into());
    assert_eq!(shown_with(&gui, "안녕…"), (nanum, size));
    gui.press("자동 · 나눔고딕");
    gui.press("검은고딕");
    gui.rest(2);
    gui.find("이 폰트에 없는 글자: …");
    gui.press("42");
    gui.frame(vec![Input::Text("84".into())]);
    gui.key(Key::Enter, Modifiers::NONE);
    gui.rest(2);
    let black = egui::FontFamily::Name("black-han-sans".into());
    assert_eq!(shown_with(&gui, "안녕…"), (black, size * 2.));
    let look = Look {
        font: Some("black-han-sans".into()),
        size: 84.,
        ..Look::default()
    };
    assert_eq!(gui.app.look, look);
    assert!(!gui.app.looks_changed);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.ass");
    let app = &mut gui.app;
    let (font, look) = (app.font(), app.look.clone());
    app.submit(Job::Export(path.clone(), app.rows.clone(), font, look));
    gui.wait("save", |a| !a.busy);
    let ass = std::fs::read_to_string(path).unwrap();
    assert!(ass.contains("Style: Single,Black Han Sans,84,") && ass.contains("[Fonts]"));
}
#[test]
fn one_outline_for_all_subtitles_can_be_chosen_and_left_again() {
    let mut gui = Gui::new();
    gui.open(OTHER);
    gui.app.rows = rows(&["하나", "둘"]);
    gui.app.export_format = 3;
    gui.rest(2);
    // The width in the table is the one that is saved.
    gui.find("6.0%");
    let own = Some(TextColors {
        width: Some(123),
        ..Default::default()
    });
    gui.app.rows[0].colors = own;
    gui.rest(2);
    gui.press("원본대로");
    gui.press("모두 같게");
    gui.rest(2);
    // Starts with what the subtitles have.
    assert_eq!(gui.app.look.border, Some(123));
    gui.press("12.3%");
    gui.frame(vec![Input::Text("20".into())]);
    gui.key(Key::Enter, Modifiers::NONE);
    gui.rest(2);
    assert_eq!(gui.app.look.border, Some(200));
    assert!(!gui.app.looks_changed);
    assert!(gui.seen("12.3%").is_none(), "The table shows what is saved");
    gui.press("모두 같게");
    gui.press("원본대로");
    gui.rest(2);
    assert_eq!(gui.app.look, Look::default());
    assert_eq!(gui.app.rows[0].colors, own);
    gui.find("12.3%");
}
#[test]
fn a_font_put_into_the_folder_is_there_on_return() {
    let dir = tempfile::tempdir().unwrap();
    let mut gui = Gui::new();
    gui.open(OTHER);
    gui.app.rows = rows(&["안녕"]);
    gui.app.export_format = 3;
    gui.app.font_folder = dir.path().into();
    // Chosen the last time.
    gui.app.look.font = Some("own:새 폰트.ttf".into());
    gui.rest(2);
    gui.find("고른 폰트 파일이 없어 자동을 씁니다.");
    let nanum = egui::FontFamily::Name("nanum".into());
    assert_eq!(shown_with(&gui, "안녕").0, nanum);
    let data = font::FONTS.iter().find(|f| f.id == "jua").unwrap().data;
    gui.focused = false;
    gui.rest(1);
    std::fs::write(dir.path().join("새 폰트.ttf"), data.unwrap()).unwrap();
    std::fs::write(dir.path().join("a.zip"), "").unwrap();
    gui.rest(2);
    assert_eq!(
        shown_with(&gui, "안녕").0,
        nanum,
        "not looked for all the time"
    );
    gui.focused = true;
    gui.rest(2);
    let own = egui::FontFamily::Name("own:새 폰트.ttf".into());
    assert_eq!(shown_with(&gui, "안녕").0, own);
    assert!(gui.seen("고른 폰트 파일이 없어 자동을 씁니다.").is_none());
    gui.find("읽지 않은 파일 1개");
    // The list has it above the others.
    let name = gui.app.own_fonts[0].name;
    gui.press(name);
    gui.rest(1);
    let height = |group: &str| gui.find(group).y;
    assert!(height("내 폰트") < height("고딕") && height("고딕") < height("굵은 제목"));
    gui.key(Key::Escape, Modifiers::NONE);
    gui.focused = false;
    gui.rest(1);
    std::fs::remove_file(dir.path().join("새 폰트.ttf")).unwrap();
    gui.focused = true;
    gui.rest(2);
    assert_eq!(shown_with(&gui, "안녕").0, nanum);
}

#[test]
fn every_model_can_be_chosen_with_the_settings_it_has() {
    let mut gui = Gui::new();
    gui.size.y = 2400.;
    let detect = "글자 영역 자동 검출 후 인식";
    let versions = "고급 설정 · 모델 버전 / 실행 경로";
    gui.rest(2);
    gui.press(versions);
    gui.rest(12);
    assert!(gui.seen(detect).is_none(), "CPT decides by itself");
    assert!(gui.seen("모델 버전 (보통 main 유지)").is_some());
    gui.press("Manga OCR CPT v2");
    gui.press("Hayai OCR v2.7");
    gui.rest(3);
    assert_eq!(gui.app.settings.model, HAYAI_MODEL);
    assert!(gui.seen("모델 버전 (보통 main 유지)").is_none());
    assert!(gui.seen("Paddle 모델 세부 설정").is_none());
    gui.press(detect);
    assert!(gui.app.settings.detect_text);
    gui.press("Hayai OCR v2.7");
    gui.press("PaddleOCR-VL 1.6");
    for (id, next) in [
        (PADDLE_MODEL, "PaddleOCR-VL 1.8 만화용"),
        (PADDLE_MANGA_MODEL, ""),
    ] {
        gui.rest(3);
        assert_eq!(gui.app.settings.model, id);
        assert!(gui.seen("Paddle 모델 세부 설정").is_some() && gui.seen(detect).is_some());
        let choice = gui.seen("모델 버전 (보통 main 유지)").is_some();
        assert_eq!(choice, id == PADDLE_MODEL);
        if !next.is_empty() {
            gui.press(model_label(id));
            gui.press(next);
        }
    }
}
#[test]
fn an_extraction_goes_straight_on_to_its_translation() {
    let server = fake::Fake::new(|n, asked| match asked.line.as_str() {
        "GET /v1/models" => fake::ok(serde_json::json!({
            "data": [{ "id": "klein:4b" }, { "id": "gross:9b" }]
        })),
        "POST /v1/chat/completions" => {
            let question = asked.body["messages"][1]["content"].as_str().unwrap();
            let lines = question.split_once("Translate:\n").unwrap().1.lines();
            let lines = lines.map(|l| format!("{} 번역 {n}", l.split_once(' ').unwrap().0));
            let text = lines.collect::<Vec<_>>().join("\n");
            fake::ok(serde_json::json!({ "choices": [{ "message": { "content": text } }] }))
        }
        _ => fake::ok(serde_json::Value::Null),
    });
    let mut gui = Gui::new();
    gui.size = vec2(1500., 1400.);
    gui.app.settings.worker = "tests/fake_worker.py".into();
    gui.app.settings.python = "python".into();
    gui.app.settings.model = "mock-japanese".into();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("번역할 영상.mp4");
    std::fs::copy(OTHER, &path).unwrap();
    gui.open(path.to_str().unwrap());
    gui.app.ai.config.auto = true;
    // Without a key the extraction does not even begin.
    gui.press("영상 전체 자막 추출");
    assert!(!gui.app.busy && gui.app.rows.is_empty());
    assert!(gui.app.status.contains("API 키"), "{}", gui.app.status);
    gui.app.ai.config.provider = ai::Provider::Local;
    gui.app.ai.config.server = server.url.clone();
    gui.press("영상 전체 자막 추출");
    assert!(
        gui.app.status.contains("모델을 고르지"),
        "{}",
        gui.app.status
    );
    // The models come from the server and are picked from the list.
    gui.rest(1);
    gui.press("목록 불러오기");
    gui.wait("models", |a| !a.busy);
    gui.press("모델 고르기");
    gui.rest(1);
    gui.press("gross:9b");
    assert_eq!(gui.app.ai.config.choice().model, "gross:9b");
    gui.press("영상 전체 자막 추출");
    gui.wait("translated", |a| !a.busy);
    assert!(!gui.app.rows.is_empty());
    assert!(
        gui.texts().iter().all(|t| t.starts_with("번역 ")),
        "{:?}",
        gui.texts()
    );
    let status = gui.app.status.clone();
    assert!(
        status.contains("추출 완료") && status.contains("번역했습니다"),
        "{status}"
    );
    // It can be taken back, and then done again by hand.
    gui.press("AI 번역 되돌리기");
    assert!(!gui.texts().iter().any(|t| t.contains("번역")));
    let count = gui.app.rows.len();
    gui.press(&format!("AI로 번역 ({count})"));
    gui.wait("translated again", |a| !a.busy);
    assert!(gui.texts().iter().all(|t| t.starts_with("번역 ")));
    // A selected row is translated anew, the others stay.
    let before: Vec<String> = gui.texts().iter().map(|t| t.to_string()).collect();
    gui.app.selected_rows.insert(0);
    gui.rest(1);
    gui.press("선택한 1개 AI로 번역");
    gui.wait("one row", |a| !a.busy);
    assert_ne!(gui.texts()[0], before[0]);
    assert_eq!(gui.texts()[1..], before[1..]);
}
#[test]
fn a_key_is_never_shown_and_can_be_removed() {
    const OPENAI: ai::Provider = ai::Provider::OpenAi;
    let mut gui = Gui::new();
    gui.size = vec2(1500., 1400.);
    gui.rest(2);
    gui.press("API 키 붙여넣기");
    gui.frame(vec![Input::Text("sk-geheim".into())]);
    gui.rest(1);
    assert!(gui.seen("API 키 붙여넣기").is_none() && gui.seen("sk-geheim").is_none());
    // Saving it here would ask the real service for its models.
    let keys = ai::Keys::Memory(Default::default());
    keys.set(OPENAI, "sk-geheim").unwrap();
    gui.app.ai = ai_ui::AiUi::new(Default::default(), keys);
    gui.rest(2);
    gui.find("API 키 저장됨");
    gui.press("키 지우기");
    assert_eq!(gui.app.ai.keys.get(OPENAI).unwrap(), None);
    gui.rest(1);
    gui.find("API 키 붙여넣기");
}
#[test]
fn the_window_rests_when_nothing_happens() {
    const SHORT: Duration = Duration::from_millis(50);
    let mut gui = Gui::new();
    gui.open(OTHER);
    gui.rest(60);
    assert!(gui.pause > SHORT * 4, "{:?}", gui.pause);
    // At the first move it is all there again, and for a while after the last.
    gui.frame(vec![Input::PointerMoved(pos2(30., 30.))]);
    assert!(gui.pause <= SHORT);
    gui.rest(20);
    assert!(gui.pause <= SHORT);
    gui.rest(60);
    assert!(gui.pause > SHORT * 4);
    for page in [true, false] {
        gui.app.guide_open = page;
        gui.app.busy = true;
        gui.rest(1);
        assert!(gui.pause <= SHORT);
        gui.app.busy = false;
    }
}
#[test]
fn exact_times_and_skipping_can_be_switched_off() {
    let mut gui = Gui::new();
    // High enough for all settings.
    gui.size.y = 4000.;
    gui.rest(3);
    assert!(gui.app.settings.fit_times);
    gui.press("자막이 바뀌는 순간에 시각 맞추기");
    assert!(!gui.app.settings.fit_times);
    assert!(gui.app.settings.skip_same);
    gui.press("같은 자막이 이어지면 건너뛰며 읽기");
    assert!(!gui.app.settings.skip_same);
}
