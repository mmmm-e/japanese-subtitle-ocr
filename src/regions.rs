//! The areas of a picture that subtitles are read from, and those kept under a name so that they
//! need not be drawn again for every video.
use anyhow::bail;
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Region {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl Default for Region {
    fn default() -> Self {
        Self {
            x: 0.05,
            y: 0.72,
            w: 0.9,
            h: 0.24,
        }
    }
}
impl Region {
    /// Smallest side, as a share of the picture.
    const MIN_SIDE: f32 = 0.005;
    /// Moved by a drag, kept inside the picture.
    pub fn moved(self, dx: f32, dy: f32) -> Self {
        // Not `clamp`: at an edge, rounding can turn the range inside out, which makes it panic.
        let slide = |at: f32, size: f32| at.min(1. - size).max(0.);
        Self {
            x: slide(self.x + dx, self.w),
            y: slide(self.y + dy, self.h),
            ..self
        }
    }
    /// Lower right corner dragged, kept inside the picture.
    pub fn resized(self, dx: f32, dy: f32) -> Self {
        let grow = |size: f32, at: f32| size.min(1. - at).max(Self::MIN_SIDE);
        Self {
            w: grow(self.w + dx, self.x),
            h: grow(self.h + dy, self.y),
            ..self
        }
    }
    /// Drawn from one corner to the other.
    pub fn between(a: (f32, f32), b: (f32, f32)) -> Self {
        let start = |a: f32, b: f32| a.min(b).clamp(0., 1. - Self::MIN_SIDE);
        Self {
            x: start(a.0, b.0),
            y: start(a.1, b.1),
            w: (b.0 - a.0).abs().max(Self::MIN_SIDE),
            h: (b.1 - a.1).abs().max(Self::MIN_SIDE),
        }
    }
    /// Whether there is anything in it.
    pub(crate) fn check(&self) -> anyhow::Result<()> {
        if ![self.x, self.y, self.w, self.h]
            .iter()
            .all(|v| v.is_finite())
            || self.w <= 0.
            || self.h <= 0.
        {
            bail!("Invalid subtitle region");
        }
        Ok(())
    }
    pub fn crop(&self, img: &image::DynamicImage) -> anyhow::Result<image::DynamicImage> {
        self.check()?;
        let (w, h) = (img.width(), img.height());
        let x = (self.x.clamp(0., 0.999) * w as f32) as u32;
        let y = (self.y.clamp(0., 0.999) * h as f32) as u32;
        Ok(img.crop_imm(
            x,
            y,
            ((self.w * w as f32) as u32).clamp(1, w - x),
            ((self.h * h as f32) as u32).clamp(1, h - y),
        ))
    }
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubtitleLane {
    #[default]
    Single,
    Left,
    Right,
}
impl SubtitleLane {
    pub fn label(self) -> &'static str {
        match self {
            Self::Single => "전체",
            Self::Left => "왼쪽",
            Self::Right => "오른쪽",
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct RegionTrack {
    pub lane: SubtitleLane,
    pub region: Region,
}
impl RegionTrack {
    pub fn split() -> [Self; 2] {
        [
            Self {
                lane: SubtitleLane::Left,
                region: Region {
                    x: 0.02,
                    y: 0.60,
                    w: 0.46,
                    h: 0.38,
                },
            },
            Self {
                lane: SubtitleLane::Right,
                region: Region {
                    x: 0.52,
                    y: 0.60,
                    w: 0.46,
                    h: 0.38,
                },
            },
        ]
    }
}
/// Kept apart from settings.json: areas belong to a kind of video, not to the model.
pub const FILE: &str = "regions.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    /// One whole area, or the left and the right one.
    pub tracks: Vec<RegionTrack>,
}
impl Preset {
    /// Whether these are still the areas that were stored.
    pub fn matches(&self, tracks: &[RegionTrack]) -> bool {
        let sides = |r: Region| [r.x, r.y, r.w, r.h];
        let near = |a: Region, b: Region| {
            let pairs = sides(a).into_iter().zip(sides(b));
            pairs.into_iter().all(|(a, b)| (a - b).abs() < 0.0005)
        };
        self.tracks.len() == tracks.len()
            && self
                .tracks
                .iter()
                .zip(tracks)
                .all(|(a, b)| a.lane == b.lane && near(a.region, b.region))
    }
    /// A file edited by hand must not lead to an area outside the picture.
    fn usable(&self) -> bool {
        use SubtitleLane::*;
        let lanes: Vec<_> = self.tracks.iter().map(|t| t.lane).collect();
        let inside = |r: Region| {
            let fits = |at: f32, size: f32| at >= 0. && size > 0. && at + size <= 1.001;
            fits(r.x, r.w) && fits(r.y, r.h)
        };
        !self.name.trim().is_empty()
            && (lanes == [Single] || lanes == [Left, Right])
            && self.tracks.iter().all(|t| inside(t.region))
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Presets {
    presets: Vec<Preset>,
    /// The one used for every video that is opened.
    current: Option<String>,
    /// Whether the stored file is known. If not, there may be areas in it that are not here.
    #[serde(skip)]
    loaded: bool,
}
impl Presets {
    /// Reads the stored areas. A file that cannot be read is moved aside instead of being
    /// overwritten later, and reported.
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    loaded: true,
                    ..Self::default()
                })
            }
            Err(e) => return Err(format!("저장한 영역을 읽지 못했습니다: {e}")),
        };
        // Some editors put a mark in front of the text.
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let mut all: Self = serde_json::from_slice(bytes).map_err(|e| {
            let aside = path.with_extension("bak");
            let kept = match std::fs::rename(path, &aside) {
                Ok(()) => format!("원래 파일은 {}에 남겨 두었습니다.", aside.display()),
                Err(e) => format!("원래 파일을 옮기지 못했습니다: {e}"),
            };
            format!("저장한 영역 파일이 손상되어 읽지 못했습니다. {kept} ({e})")
        })?;
        all.loaded = true;
        all.presets.retain(Preset::usable);
        if all.current().is_none() {
            all.current = None;
        }
        Ok(all)
    }
    /// Areas that could not be read before are kept as well. While they still cannot be read,
    /// nothing is written.
    pub fn save(&mut self, path: &Path) -> io::Result<()> {
        if !self.loaded {
            // A damaged file is moved aside by the first try, which leaves none for the second.
            let stored = Self::load(path).or_else(|_| Self::load(path));
            let mut all = stored.map_err(io::Error::other)?.presets;
            all.retain(|p| self.get(&p.name).is_none());
            all.append(&mut self.presets);
            self.presets = all;
            self.loaded = true;
        }
        // Never leaves half a file behind.
        let draft = path.with_extension("tmp");
        std::fs::write(&draft, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(draft, path)
    }
    pub fn all(&self) -> &[Preset] {
        &self.presets
    }
    pub fn get(&self, name: &str) -> Option<&Preset> {
        self.presets.iter().find(|p| p.name == name.trim())
    }
    pub fn current(&self) -> Option<&Preset> {
        self.get(self.current.as_deref()?)
    }
    pub fn select(&mut self, name: Option<&str>) {
        self.current = name.and_then(|n| self.get(n)).map(|p| p.name.clone());
    }
    /// Stores the areas and makes them the current ones. The same name replaces the older
    /// areas, no name finds a free one. Returns the name.
    pub fn store(&mut self, name: &str, tracks: Vec<RegionTrack>) -> String {
        let name = match name.trim() {
            "" => self.free_name(),
            name => name.to_string(),
        };
        match self.presets.iter_mut().find(|p| p.name == name) {
            Some(preset) => preset.tracks = tracks,
            None => self.presets.push(Preset {
                name: name.clone(),
                tracks,
            }),
        }
        self.current = Some(name.clone());
        name
    }
    pub fn free_name(&self) -> String {
        let names = (1..).map(|n| format!("영역 {n}"));
        let mut free = names.filter(|n| self.get(n).is_none());
        free.next().expect("endless names")
    }
    pub fn remove(&mut self, name: &str) {
        self.presets.retain(|p| p.name != name);
        if self.current.as_deref() == Some(name) {
            self.current = None;
        }
    }
}
