//! The video with its subtitles and the areas they are read from.
use super::{egui, look_ui::family, Studio};
use japanese_subtitle_ocr::*;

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
impl Studio {
    pub(super) fn video_ui(&mut self, ui: &mut egui::Ui) {
        let Some(v) = self.video.clone() else {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.heading("영상을 열거나 이곳으로 끌어오세요");
                    ui.label("처음 사용한다면 상단 사용 안내에서 순서와 설정 설명을 확인하세요.");
                    if ui.button("사용 안내 열기").clicked() {
                        self.guide_open = true;
                    }
                });
            });
            return;
        };
        self.player_ui(ui, &v);
        self.picture_ui(ui, &v);
    }
    /// The buttons, the volume and the timeline.
    fn player_ui(&mut self, ui: &mut egui::Ui, v: &Video) {
        ui.label(format!(
            "{} | {} × {} | {:.2}초",
            v.path.display(),
            v.width,
            v.height,
            v.duration
        ));
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(if self.playing {
                    "일시정지"
                } else {
                    "재생"
                })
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
                ui.add(egui::Slider::new(&mut target, 0.0..=v.duration).text("재생 위치 (초)"))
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
    }
    /// The picture, as large as there is room, with everything on it.
    fn picture_ui(&mut self, ui: &mut egui::Ui, v: &Video) {
        let Some(tex) = &self.texture else {
            return;
        };
        let available = ui.available_size();
        let aspect = tex.size_vec2();
        let scale = (available.x / aspect.x)
            .min((available.y - 60.).max(1.) / aspect.y)
            .max(0.001);
        let (rect, response) = ui.allocate_exact_size(aspect * scale, egui::Sense::drag());
        ui.painter().image(
            tex.id(),
            rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
            egui::Color32::WHITE,
        );
        if self.show_subtitles {
            self.paint_subtitles(ui, rect);
        }
        let area = self.paint_areas(ui, rect);
        if !self.busy && !self.playing {
            self.drag_area(&response, rect, area);
        }
        ui.small("일시정지 후 조정: 영역 밖 드래그 → 새 지정 / 안쪽 → 이동 / 우측 하단 손잡이 → 크기 변경");
        ui.label(format!(
            "원본 기준 자막 영역: x={} / y={} / 가로={} / 세로={} 픽셀",
            (self.region.x * v.width as f32) as u32,
            (self.region.y * v.height as f32) as u32,
            (self.region.w * v.width as f32) as u32,
            (self.region.h * v.height as f32) as u32
        ));
    }
    /// Drawn like the ASS file: centred lines and an outline of the same proportion.
    fn paint_subtitles(&self, ui: &egui::Ui, rect: egui::Rect) {
        let borders = ass::Borders::new(&self.rows, &self.look);
        let font = self.font();
        for lane in [
            SubtitleLane::Single,
            SubtitleLane::Left,
            SubtitleLane::Right,
        ] {
            let bounds = match lane {
                SubtitleLane::Single => rect,
                SubtitleLane::Left => {
                    egui::Rect::from_min_max(rect.min, egui::pos2(rect.center().x, rect.bottom()))
                }
                SubtitleLane::Right => {
                    egui::Rect::from_min_max(egui::pos2(rect.center().x, rect.top()), rect.max)
                }
            };
            let size = (rect.width() / 45.).clamp(12., 26.) * self.look.size() / ass::FONT;
            let font_id = egui::FontId::new(size, family(font));
            let layout = |border| {
                let mut job = overlay_text(&self.rows, self.time, lane, &font_id, &borders, border);
                job.wrap.max_width = (bounds.width() - 24.).max(1.);
                job.halign = egui::Align::Center;
                ui.fonts(|fonts| fonts.layout_job(job))
            };
            let letters = layout(None);
            if letters.is_empty() {
                continue;
            }
            let painter = ui.painter().with_clip_rect(bounds);
            let pos = egui::pos2(
                bounds.center().x,
                (rect.bottom() - letters.size().y - 12.).max(rect.top()),
            );
            let mut widths: Vec<f32> = shown(&self.rows, self.time, lane)
                .flat_map(|row| {
                    std::iter::once(None)
                        .chain((0..row.accents.len()).map(Some))
                        .map(|a| borders.of(row, a))
                })
                .collect();
            widths.sort_by(|a, b| b.total_cmp(a));
            widths.dedup();
            for width in widths.into_iter().filter(|w| *w > 0.) {
                let outline = layout(Some(width));
                // The inner ring closes the gap that thin strokes would leave.
                for step in 0..32 {
                    let reach = font.outline(width, size) * if step % 2 == 0 { 1. } else { 0.5 };
                    let around =
                        egui::Vec2::angled(step as f32 * std::f32::consts::TAU / 32.) * reach;
                    painter.galley(pos + around, outline.clone(), egui::Color32::BLACK);
                }
            }
            painter.galley(pos, letters, egui::Color32::WHITE);
        }
    }
    /// Marks the areas and returns where the selected one is.
    fn paint_areas(&self, ui: &egui::Ui, rect: egui::Rect) -> egui::Rect {
        let placed = |region: &Region| {
            egui::Rect::from_min_size(
                rect.min + egui::vec2(region.x, region.y) * rect.size(),
                egui::vec2(region.w, region.h) * rect.size(),
            )
        };
        let selected = placed(&self.region);
        let (color, other_color, side, other_side) = match self.selected_region {
            1 if self.dual_regions => (
                egui::Color32::LIGHT_BLUE,
                egui::Color32::LIGHT_GREEN,
                "오른쪽 · 선택됨",
                "왼쪽",
            ),
            _ => (
                egui::Color32::LIGHT_GREEN,
                egui::Color32::LIGHT_BLUE,
                "왼쪽 · 선택됨",
                "오른쪽",
            ),
        };
        let outline = |area, width: f32, color| {
            let stroke = egui::Stroke::new(width, color);
            ui.painter()
                .rect_stroke(area, 0., stroke, egui::StrokeKind::Inside);
        };
        let label = |area: egui::Rect, text, color| {
            ui.painter().text(
                area.min + egui::vec2(5., 3.),
                egui::Align2::LEFT_TOP,
                text,
                egui::FontId::proportional(13.),
                color,
            );
        };
        if self.dual_regions {
            let other = placed(&self.other_region);
            outline(other, 1., other_color.gamma_multiply(0.65));
            label(other, other_side, other_color);
        }
        outline(selected, 2., color);
        ui.painter().circle_filled(selected.max, 5., color);
        if self.dual_regions {
            label(selected, side, color);
        }
        selected
    }
    /// Draws a new area, moves the selected one or changes its size, depending on where it began.
    fn drag_area(&mut self, response: &egui::Response, rect: egui::Rect, area: egui::Rect) {
        if response.drag_started() {
            if let Some(p) = response.interact_pointer_pos() {
                let mode = if p.distance(area.max) < 16. {
                    2
                } else if area.contains(p) {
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
    pub(super) fn set_image(&mut self, ctx: &egui::Context, rgb: image::RgbaImage) {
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
    pub(super) fn seek_to(&mut self, time: f64, play: bool) {
        if let Some(video) = self.video.clone() {
            self.time = time.clamp(0., (video.duration - 0.001).max(0.));
            self.playing = play;
            self.player_loaded = true;
            self.player
                .load(video, self.settings.clone(), self.time, !play, self.volume);
            self.playback_status = "재생할 장면을 준비하는 중…".into();
        }
    }
    pub(super) fn stop_playback(&mut self) {
        self.player.stop();
        self.player_loaded = false;
        self.playing = false;
        self.scrubbing = false;
    }
    pub(super) fn toggle_play(&mut self, duration: f64) {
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
}
