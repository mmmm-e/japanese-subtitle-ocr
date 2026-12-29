//! Colour themes. Values come from each project's published palette; where a palette has no
//! colour for a role the field is NONE and a shade is derived from its background.
//! Text is nudged lighter or darker only when the published pair is too faint to read.
use super::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke, TextStyle};
use japanese_subtitle_ocr::{ai::Config, font::Look};
use serde_json::Value;
use std::path::Path;

const FILE: &str = "ui.json";
const NONE: u32 = u32::MAX;
fn all_stored(file: &Path) -> serde_json::Map<String, Value> {
    let all = std::fs::read(file).ok();
    all.and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
fn stored(file: &Path, key: &str) -> Option<Value> {
    all_stored(file).remove(key)
}
/// Kept apart from settings.json: looks must not touch OCR settings or cache keys.
fn store(file: &Path, key: &str, value: Value) -> std::io::Result<()> {
    let mut all = all_stored(file);
    all.insert(key.into(), value);
    std::fs::write(file, Value::Object(all).to_string())
}
pub fn load_look() -> Look {
    let look = stored(FILE.as_ref(), "subtitles");
    look.and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}
pub fn save_look(look: &Look) -> std::io::Result<()> {
    store(FILE.as_ref(), "subtitles", serde_json::to_value(look)?)
}
pub fn load_ai() -> Config {
    let config = stored(FILE.as_ref(), "translation");
    config
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}
/// Never holds a key, see `ai::Keys`.
pub fn save_ai(config: &Config) -> std::io::Result<()> {
    store(FILE.as_ref(), "translation", serde_json::to_value(config)?)
}
/// WCAG AA for normal text.
const READABLE: f32 = 4.5;

pub struct Palette {
    pub id: &'static str,
    pub name: &'static str,
    pub dark: bool,
    bg: u32,
    /// Text fields and the progress track.
    inset: u32,
    /// Buttons, then the same under the pointer.
    surface: u32,
    hover: u32,
    line: u32,
    text: u32,
    muted: u32,
    accent: u32,
    red: u32,
    yellow: u32,
    green: u32,
}
macro_rules! themes {
    ($($id:literal $name:literal $dark:literal
       $bg:tt $inset:tt $surface:tt $hover:tt $line:tt $text:tt $muted:tt
       $accent:tt $red:tt $yellow:tt $green:tt;)*) => {
        &[$(Palette {
            id: $id, name: $name, dark: $dark,
            bg: $bg, inset: $inset, surface: $surface, hover: $hover, line: $line,
            text: $text, muted: $muted,
            accent: $accent, red: $red, yellow: $yellow, green: $green,
        }),*]
    };
}
#[rustfmt::skip]
pub const THEMES: &[Palette] = themes! {
    // id name dark | bg inset surface hover line | text muted | accent red yellow green
    "default" "기본" true
        0x1b1b1b 0x0f0f0f 0x303030 0x444444 0x555555 0xe6e6e6 0x9a9a9a 0x5aa9e6 0xff8080 0xf2d16b 0x90ee90;
    "dracula" "Dracula" true
        0x282a36 NONE 0x44475a NONE 0x44475a 0xf8f8f2 0x6272a4 0xbd93f9 0xff5555 0xf1fa8c 0x50fa7b;
    "nord" "Nord" true
        0x2e3440 NONE 0x3b4252 0x434c5e 0x434c5e 0xd8dee9 0x4c566a 0x88c0d0 0xbf616a 0xebcb8b 0xa3be8c;
    "catppuccin-mocha" "Catppuccin Mocha" true
        0x1e1e2e 0x181825 0x313244 0x45475a 0x585b70 0xcdd6f4 0x6c7086 0xcba6f7 0xf38ba8 0xf9e2af 0xa6e3a1;
    "catppuccin-macchiato" "Catppuccin Macchiato" true
        0x24273a 0x1e2030 0x363a4f 0x494d64 0x5b6078 0xcad3f5 0x6e738d 0xc6a0f6 0xed8796 0xeed49f 0xa6da95;
    "gruvbox-dark" "Gruvbox Dark" true
        0x282828 0x1d2021 0x3c3836 0x504945 0x665c54 0xebdbb2 0x928374 0x83a598 0xfb4934 0xfabd2f 0xb8bb26;
    "solarized-dark" "Solarized Dark" true
        0x002b36 NONE 0x073642 NONE 0x586e75 0x839496 0x586e75 0x268bd2 0xdc322f 0xb58900 0x859900;
    "tokyo-night" "Tokyo Night" true
        0x1a1b26 0x16161e 0x292e42 0x3b4261 0x3b4261 0xc0caf5 0x565f89 0x7aa2f7 0xf7768e 0xe0af68 0x9ece6a;
    "tokyo-night-storm" "Tokyo Night Storm" true
        0x24283b 0x1f2335 0x292e42 0x3b4261 0x3b4261 0xc0caf5 0x565f89 0x7aa2f7 0xf7768e 0xe0af68 0x9ece6a;
    "one-dark" "One Dark" true
        0x282c34 0x21252b 0x31353f 0x393f4a 0x3b3f4c 0xabb2bf 0x5c6370 0x61afef 0xe86671 0xe5c07b 0x98c379;
    "monokai" "Monokai" true
        0x272822 NONE 0x3c3d37 0x49483e 0x64645e 0xf8f8f2 0x75715e 0x66d9ef 0xf92672 0xe6db74 0xa6e22e;
    "rose-pine" "Rosé Pine" true
        0x191724 0x16141f 0x26233a 0x403d52 0x403d52 0xe0def4 0x6e6a86 0xc4a7e7 0xeb6f92 0xf6c177 0x95b1ac;
    "everforest-dark" "Everforest Dark" true
        0x2d353b 0x232a2e 0x343f44 0x3d484d 0x3d484d 0xd3c6aa 0x859289 0x7fbbb3 0xe67e80 0xdbbc7f 0xa7c080;
    "kanagawa" "Kanagawa" true
        0x1f1f28 0x181820 0x2a2a37 0x363646 0x363646 0xdcd7ba 0x727169 0x7e9cd8 0xe46876 0xc0a36e 0x98bb6c;
    "ayu-mirage" "Ayu Mirage" true
        0x212733 NONE 0x343f4c 0x3d4751 0x3d4751 0xd9d7ce 0x5c6773 0xffcc66 0xff3333 0xffd57f 0xbbe67e;
    "catppuccin-latte" "Catppuccin Latte" false
        0xeff1f5 NONE 0xccd0da 0xbcc0cc 0xacb0be 0x4c4f69 0x9ca0b0 0x8839ef 0xd20f39 0xdf8e1d 0x40a02b;
    "gruvbox-light" "Gruvbox Light" false
        0xfbf1c7 NONE 0xebdbb2 0xd5c4a1 0xbdae93 0x3c3836 0x928374 0x076678 0x9d0006 0xb57614 0x79740e;
    "solarized-light" "Solarized Light" false
        0xfdf6e3 NONE 0xeee8d5 NONE 0x93a1a1 0x657b83 0x93a1a1 0x268bd2 0xdc322f 0xb58900 0x859900;
    "one-light" "One Light" false
        0xfafafa NONE 0xf0f0f0 0xe6e6e6 0xdcdcdc 0x383a42 0xa0a1a7 0x4078f2 0xe45649 0x986801 0x50a14f;
    "rose-pine-dawn" "Rosé Pine Dawn" false
        0xfaf4ed NONE 0xf2e9e1 0xdfdad9 0xdfdad9 0x464261 0x9893a5 0x907aa9 0xb4637a 0xea9d34 0x6d8f89;
    "everforest-light" "Everforest Light" false
        0xfdf6e3 NONE 0xefebd4 0xeaedc8 0xeaedc8 0x5c6a72 0x939f91 0x3a94c5 0xf85552 0xdfa000 0x8da101;
};

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}
fn mix(a: Color32, b: Color32, share: f32) -> Color32 {
    let c = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * share).round() as u8;
    Color32::from_rgb(c(a.r(), b.r()), c(a.g(), b.g()), c(a.b(), b.b()))
}
fn luminance(c: Color32) -> f32 {
    let f = |v: u8| {
        let v = v as f32 / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}
fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
/// The colour itself when it reads well on every background, otherwise the nearest shade that does.
fn readable(color: Color32, on: &[Color32]) -> Color32 {
    let worst = |c| on.iter().map(|&b| contrast(c, b)).fold(f32::MAX, f32::min);
    let end = if worst(Color32::WHITE) > worst(Color32::BLACK) {
        Color32::WHITE
    } else {
        Color32::BLACK
    };
    (0..=50)
        .map(|step| mix(color, end, step as f32 / 50.))
        .find(|&c| worst(c) >= READABLE)
        .unwrap_or(end)
}

impl Palette {
    pub fn load() -> &'static Self {
        let id = stored(FILE.as_ref(), "theme");
        let theme = id.and_then(|id| THEMES.iter().find(|t| id == t.id));
        theme.unwrap_or(&THEMES[0])
    }
    pub fn save(&self) -> std::io::Result<()> {
        store(FILE.as_ref(), "theme", self.id.into())
    }
    fn bg(&self) -> Color32 {
        rgb(self.bg)
    }
    fn inset(&self) -> Color32 {
        match self.inset {
            NONE if self.dark => mix(self.bg(), Color32::BLACK, 0.25),
            NONE => mix(self.bg(), Color32::WHITE, 0.7),
            hex => rgb(hex),
        }
    }
    fn hover(&self) -> Color32 {
        match self.hover {
            NONE => mix(rgb(self.surface), rgb(self.text), 0.15),
            hex => rgb(hex),
        }
    }
    /// Cards and striped rows.
    fn card(&self) -> Color32 {
        mix(self.bg(), rgb(self.surface), 0.35)
    }
    fn selected(&self) -> Color32 {
        mix(
            self.bg(),
            rgb(self.accent),
            if self.dark { 0.38 } else { 0.25 },
        )
    }
    fn on_page(&self, hex: u32) -> Color32 {
        readable(rgb(hex), &[self.bg(), self.card()])
    }
    pub fn good(&self) -> Color32 {
        self.on_page(self.green)
    }
    pub fn muted(&self) -> Color32 {
        self.on_page(self.muted)
    }
    /// The one main action of an area.
    pub fn primary(&self, text: impl Into<String>) -> egui::Button<'static> {
        let fill = rgb(self.accent);
        let label = readable(self.bg(), &[fill]);
        egui::Button::new(RichText::new(text).strong().color(label)).fill(fill)
    }
    fn visuals(&self) -> egui::Visuals {
        let mut v = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let (bg, surface, hover) = (self.bg(), rgb(self.surface), self.hover());
        let (line, accent) = (rgb(self.line), rgb(self.accent));
        let strong = readable(rgb(self.text), &[bg, self.card(), surface, hover]);
        let widget = |fill: Color32, line: Color32, text: Color32| egui::style::WidgetVisuals {
            bg_fill: fill,
            weak_bg_fill: fill,
            bg_stroke: Stroke::new(1_f32, line),
            corner_radius: CornerRadius::same(4),
            fg_stroke: Stroke::new(1_f32, text),
            expansion: 0.,
        };
        // Labels sit slightly back so that headings, inputs and buttons lead.
        let label = mix(strong, self.muted(), 0.3);
        v.widgets.noninteractive = widget(bg, line, readable(label, &[bg, self.card()]));
        v.widgets.inactive = widget(surface, line, strong);
        v.widgets.hovered = widget(hover, accent, strong);
        v.widgets.active = widget(hover, accent, strong);
        v.widgets.open = widget(hover, line, strong);
        v.selection.bg_fill = self.selected();
        v.selection.stroke = Stroke::new(1_f32, readable(strong, &[self.selected(), self.inset()]));
        v.hyperlink_color = self.on_page(self.accent);
        v.warn_fg_color = self.on_page(self.yellow);
        v.error_fg_color = self.on_page(self.red);
        v.faint_bg_color = self.card();
        v.extreme_bg_color = self.inset();
        v.code_bg_color = self.inset();
        v.panel_fill = bg;
        v.window_fill = bg;
        v.window_stroke = Stroke::new(1_f32, line);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        v.slider_trailing_fill = true;
        v
    }
    pub fn apply(&self, ctx: &egui::Context) {
        let theme = if self.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        ctx.set_theme(theme);
        ctx.style_mut_of(theme, |style| {
            style.visuals = self.visuals();
            for (kind, size) in [
                (TextStyle::Small, 11.5),
                (TextStyle::Body, 13.5),
                (TextStyle::Button, 13.5),
                (TextStyle::Monospace, 13.),
                (TextStyle::Heading, 18.),
            ] {
                if let Some(font) = style.text_styles.get_mut(&kind) {
                    font.size = size;
                }
            }
            style.spacing.item_spacing = egui::vec2(8., 6.);
            style.spacing.button_padding = egui::vec2(10., 4.);
            style.spacing.interact_size.y = 24.;
            style.spacing.window_margin = Margin::same(12);
            // Long lists would end at 400 otherwise.
            style.spacing.default_area_size.y = 640.;
        });
    }
    /// Background, accent and the three signal colours at a glance.
    pub fn swatch(&self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(64., 16.), egui::Sense::hover());
        let painter = ui.painter();
        painter.rect(
            rect,
            4.,
            self.bg(),
            Stroke::new(1_f32, rgb(self.line)),
            egui::StrokeKind::Inside,
        );
        for (i, hex) in [self.accent, self.green, self.yellow, self.red]
            .into_iter()
            .enumerate()
        {
            let x = rect.left() + 11. + 14. * i as f32;
            painter.circle_filled(egui::pos2(x, rect.center().y), 4.5, rgb(hex));
        }
    }
}
/// A titled group of related controls.
pub fn card<R>(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::group(ui.style())
        .fill(ui.visuals().faint_bg_color)
        .corner_radius(8)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !title.is_empty() {
                ui.label(RichText::new(title).strong().size(14.5));
            }
            body(ui)
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_theme_and_the_subtitle_font_leave_each_other_alone() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("ui.json");
        assert_eq!(stored(&file, "theme"), None);
        store(&file, "theme", "a".into())?;
        store(&file, "subtitles", serde_json::to_value(Look::default())?)?;
        store(&file, "theme", "b".into())?;
        assert_eq!(stored(&file, "theme"), Some("b".into()));
        let look = stored(&file, "subtitles").unwrap();
        assert_eq!(serde_json::from_value::<Look>(look)?, Look::default());
        std::fs::write(&file, "{broken")?;
        assert_eq!(stored(&file, "theme"), None);
        store(&file, "theme", "c".into())?;
        assert_eq!(stored(&file, "theme"), Some("c".into()));
        Ok(())
    }
    #[test]
    fn themes_are_distinct_and_every_text_pair_is_readable() {
        assert_eq!(THEMES.len(), 21, "기본 + 20");
        let ids: std::collections::BTreeSet<_> = THEMES.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), THEMES.len());
        for t in THEMES {
            let v = t.visuals();
            assert_eq!(v.dark_mode, t.dark, "{}", t.name);
            assert_eq!(luminance(t.bg()) < 0.2, t.dark, "{}", t.name);
            let w = &v.widgets;
            let page = [v.panel_fill, v.faint_bg_color];
            let mut pairs = vec![
                (w.inactive.fg_stroke.color, w.inactive.bg_fill),
                (w.inactive.fg_stroke.color, v.extreme_bg_color),
                (w.hovered.fg_stroke.color, w.hovered.bg_fill),
                (w.active.fg_stroke.color, w.active.bg_fill),
                (w.open.fg_stroke.color, w.open.bg_fill),
                (v.selection.stroke.color, v.selection.bg_fill),
                (v.selection.stroke.color, v.extreme_bg_color),
                (readable(t.bg(), &[rgb(t.accent)]), rgb(t.accent)),
            ];
            for text in [
                w.noninteractive.fg_stroke.color,
                w.active.fg_stroke.color,
                v.warn_fg_color,
                v.error_fg_color,
                v.hyperlink_color,
                t.good(),
                t.muted(),
            ] {
                pairs.extend(page.map(|bg| (text, bg)));
            }
            for (text, bg) in pairs {
                let ratio = contrast(text, bg);
                assert!(
                    ratio >= READABLE,
                    "{}: {text:?} on {bg:?} = {ratio}",
                    t.name
                );
            }
        }
    }
}
