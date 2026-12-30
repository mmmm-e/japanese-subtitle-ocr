//! Finds the moment a subtitle appears or goes away. OCR sees a few pictures a second, so its
//! times are up to a third of a second late. While those are taken out of the video, FFmpeg also
//! writes every picture of the subtitle area, small and grey. The letters show in there when
//! they came and went.
use crate::{
    cache::{key, read_cache, write_atomic},
    check, Frame, Region, Segment, Video,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

/// Pixels of a small picture. Letters are still a few pixels wide.
pub(crate) const PIXELS: f32 = 24000.;
/// Brighter or darker by this much is another thing in the picture.
const OTHER: u8 = 36;
/// What compression does to a still picture.
pub(crate) const NOISE: u8 = 22;
/// Share of the letters that must change at once, on top of what changes little by little.
const SUDDEN: f32 = 0.18;

/// The small pictures of one area.
#[derive(Clone, Debug)]
pub(crate) struct Strip {
    pub region: Region,
    pub width: u32,
    pub height: u32,
    /// All pictures in a row, a byte per pixel.
    pub pixels: PathBuf,
    /// Their times. Written last, so it vouches for the pixels.
    pub times: PathBuf,
}
#[derive(Serialize, Deserialize)]
struct Times(Vec<f64>);
impl Strip {
    /// Where the pictures of an area are, or will be, in the folder with the frames.
    pub fn new(dir: &Path, region: Region, v: &Video) -> Self {
        let (w, h) = (region.w * v.width as f32, region.h * v.height as f32);
        let scale = (PIXELS / (w * h)).sqrt().min(1.);
        let (width, height) = ((w * scale).max(2.) as u32, (h * scale).max(2.) as u32);
        let name = &key(format!("strip-v1:{region:?}:{width}x{height}").as_bytes())[..16];
        Self {
            region,
            width,
            height,
            pixels: dir.join(format!("strip-{name}.gray")),
            times: dir.join(format!("strip-{name}.json")),
        }
    }
    pub fn ready(&self) -> bool {
        Pictures::open(self, 0.).is_some()
    }
    /// FFmpeg's filters that make the pictures. More than 30 a second would tell little more.
    pub fn filters(&self) -> String {
        let Region { x, y, w, h } = self.region;
        let (w, h) = (w.min(1. - x), h.min(1. - y));
        format!(
            "select='isnan(prev_selected_t)+gte(t-prev_selected_t,1/31)',\
             crop='max(2,iw*{w})':'max(2,ih*{h})':iw*{x}:ih*{y},\
             scale={}:{}:flags=area,format=gray",
            self.width, self.height
        )
    }
    pub fn save_times(&self, times: Vec<f64>) -> Result<()> {
        write_atomic(&self.times, &serde_json::to_vec(&Times(times))?)
    }
}
/// Small pictures that can be read, with their times on the clock of playback.
struct Pictures {
    times: Vec<f64>,
    size: usize,
    file: File,
}
impl Pictures {
    fn open(strip: &Strip, delay: f64) -> Option<Self> {
        let Times(times) = read_cache(&strip.times)?;
        let file = File::open(&strip.pixels).ok()?;
        let size = (strip.width * strip.height) as usize;
        let whole = file.metadata().ok()?.len() == (times.len() * size) as u64;
        (whole && !times.is_empty()).then(|| Self {
            times: times.into_iter().map(|t| t + delay).collect(),
            size,
            file,
        })
    }
    /// The picture that is on screen at a time.
    fn at(&self, time: f64) -> usize {
        self.times
            .partition_point(|t| *t <= time + 1e-4)
            .saturating_sub(1)
    }
    /// Some pictures in a row, both ends included.
    fn read(&mut self, first: usize, last: usize) -> std::io::Result<Vec<u8>> {
        let mut bytes = vec![0; (last + 1 - first) * self.size];
        self.file
            .seek(SeekFrom::Start((first * self.size) as u64))?;
        self.file.read_exact(&mut bytes)?;
        Ok(bytes)
    }
    fn one(&mut self, index: usize) -> std::io::Result<Vec<u8>> {
        self.read(index, index)
    }
}
/// How many of the times could be corrected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fitted {
    pub found: usize,
    pub of: usize,
}
/// Moves the times of rows, which are those of `frames`, to when the letters really came and
/// went. A time stays as it is where that is not clear.
pub(crate) fn fit(
    rows: &mut [Segment],
    frames: &[Frame],
    strip: &Strip,
    v: &Video,
    c: &AtomicBool,
) -> Result<Option<Fitted>> {
    let Some(mut pictures) = Pictures::open(strip, v.delay) else {
        return Ok(None);
    };
    let mut fitted = Fitted::default();
    let mut touching = Vec::new();
    for i in 0..rows.len() {
        check(c)?;
        touching.push(i + 1 < rows.len() && (rows[i].end - rows[i + 1].start).abs() < 0.002);
        let first = frames.partition_point(|f| f.time < rows[i].start - 1e-6);
        let after = frames.partition_point(|f| f.time < rows[i].end - 1e-6);
        if first >= after {
            continue;
        }
        let letters = Letters::find(&mut pictures, frames, first, after, strip.width as usize)?;
        if first > 0 {
            fitted.of += 1;
            if let Some(time) = letters.came(&mut pictures, frames, first)? {
                rows[i].start = time;
                fitted.found += 1;
            }
        }
        if after < frames.len() {
            fitted.of += 1;
            if let Some(time) = letters.went(&mut pictures, frames, after)? {
                rows[i].end = time;
                fitted.found += 1;
            }
        }
    }
    // One subtitle that takes the place of another must leave neither a gap nor an overlap.
    for i in (0..rows.len()).filter(|i| touching[*i]) {
        let next = rows[i + 1].start;
        if rows[i].end > next || next - rows[i].end < 0.05 {
            rows[i].end = next.max(rows[i].start + 0.001);
        }
    }
    Ok(Some(fitted))
}
/// What is known of the pixels of one subtitle.
struct Letters {
    /// Pictures that show it, one near its beginning and one near its end.
    early: (usize, Vec<u8>),
    late: (usize, Vec<u8>),
    /// How much a pixel tells about the letters, 0 for most.
    came: Vec<u32>,
    went: Vec<u32>,
    before: Vec<u8>,
    behind: Vec<u8>,
}
impl Letters {
    /// `first` is the first frame that shows the subtitle, `after` the first that does not.
    fn find(
        pictures: &mut Pictures,
        frames: &[Frame],
        first: usize,
        after: usize,
        width: usize,
    ) -> Result<Self> {
        let last = after - 1;
        // It may still be growing in the very first one and already be fading in the last.
        let late = if last - first >= 2 { last - 1 } else { last };
        let early = (first + 1).min(last);
        let (early, late) = (
            pictures.at(frames[early].time),
            pictures.at(frames[late].time),
        );
        // Seen in one frame only, it still stood there for a moment on one side at least.
        let beside = match early == late {
            true => {
                let (from, to) = (early.saturating_sub(3), early + 3);
                let to = to.min(pictures.times.len() - 1);
                Some((pictures.one(from)?, pictures.one(to)?))
            }
            false => None,
        };
        let middle = pictures.one((early + late) / 2)?;
        let early = (early, pictures.one(early)?);
        let late = (late, pictures.one(late)?);
        let mut other = |frame: Option<&Frame>| match frame {
            Some(f) => pictures.one(pictures.at(f.time)).map(Some),
            None => Ok(None),
        };
        let before = other(first.checked_sub(1).map(|i| &frames[i]))?;
        let behind = other(frames.get(after))?;
        // Letters stand still, stand out, and were not there before or are not there after.
        let still = |p: usize| {
            let x = early.1[p];
            let same = |other: &[u8]| x.abs_diff(other[p]) <= NOISE;
            match &beside {
                Some((from, to)) => same(from) || same(to),
                None => same(&late.1) && same(&middle),
            }
        };
        let differs = |other: &Option<Vec<u8>>, p: usize| {
            other
                .as_ref()
                .is_none_or(|o| o[p].abs_diff(early.1[p]) >= OTHER)
        };
        let weights = |other: &Option<Vec<u8>>, opposite: &Option<Vec<u8>>| {
            if other.is_none() {
                return Vec::new();
            }
            let weigh = |both: bool| -> Vec<u32> {
                (0..early.1.len())
                    .map(|p| {
                        let counts =
                            still(p) && differs(other, p) && (!both || differs(opposite, p));
                        if counts {
                            contrast(&early.1, p, width) as u32
                        } else {
                            0
                        }
                    })
                    .collect()
            };
            let strict = weigh(true);
            match enough(&strict) {
                true => strict,
                false => weigh(false),
            }
        };
        let (came, went) = (weights(&before, &behind), weights(&behind, &before));
        Ok(Self {
            early,
            late,
            came,
            went,
            before: before.unwrap_or_default(),
            behind: behind.unwrap_or_default(),
        })
    }
    /// When it appeared, between the frame before `first` and that one.
    fn came(&self, p: &mut Pictures, frames: &[Frame], first: usize) -> Result<Option<f64>> {
        let (none, seen) = (p.at(frames[first - 1].time), p.at(frames[first].time));
        let (known, look) = &self.early;
        if !enough(&self.came) || none >= seen {
            return Ok(None);
        }
        let run = p.read(none, *known)?;
        let Some(shown) = jump(&likeness(&run, p.size, look, &self.before, &self.came)) else {
            return Ok(None);
        };
        // It was readable at `seen`, whatever became of it later.
        let shown = (none + shown).min(seen);
        Ok(Some((p.times[shown - 1] + p.times[shown]) / 2.))
    }
    /// When it went away, between the last frame that shows it and `after`.
    fn went(&self, p: &mut Pictures, frames: &[Frame], after: usize) -> Result<Option<f64>> {
        let (seen, none) = (p.at(frames[after - 1].time), p.at(frames[after].time));
        let (known, look) = &self.late;
        if !enough(&self.went) || seen >= none {
            return Ok(None);
        }
        let run = p.read(*known, none)?;
        let mut alike = likeness(&run, p.size, look, &self.behind, &self.went);
        alike.reverse();
        let Some(shown) = jump(&alike) else {
            return Ok(None);
        };
        let gone = (none + 1 - shown).max(seen + 1);
        Ok(Some((p.times[gone - 1] + p.times[gone]) / 2.))
    }
}
/// How much a pixel stands out from those around it, as at the edge of a stroke.
fn contrast(picture: &[u8], p: usize, width: usize) -> u8 {
    let x = p % width;
    let around = [
        (x > 0).then(|| p - 1),
        (x + 1 < width).then_some(p + 1),
        p.checked_sub(width),
        (p + width < picture.len()).then_some(p + width),
    ];
    let differences = around
        .into_iter()
        .flatten()
        .map(|q| picture[q].abs_diff(picture[p]));
    differences.max().unwrap_or(0)
}
/// Whether there are pixels that could be letters.
fn enough(weights: &[u32]) -> bool {
    weights.iter().filter(|w| **w >= 16).count() >= 24
}
/// How well each picture of `run` shows the letters, from 0 to 1.
fn likeness(run: &[u8], size: usize, look: &[u8], other: &[u8], weights: &[u32]) -> Vec<f32> {
    let total: u32 = weights.iter().sum();
    let letters: Vec<_> = (0..size).filter(|p| weights[*p] > 0).collect();
    run.chunks_exact(size)
        .map(|picture| {
            let alike = letters.iter().filter(|p| {
                // Halfway to the other look, so that fading counts from its middle.
                let near = (look[**p].abs_diff(other[**p]) / 2).max(NOISE);
                picture[**p].abs_diff(look[**p]) <= near
            });
            alike.map(|p| weights[*p]).sum::<u32>() as f32 / total.max(1) as f32
        })
        .collect()
}
/// Where a row of numbers jumps up: the index of the first high one. What moves behind the
/// letters changes the numbers little by little, so only what a jump has over the changes right
/// before and after it counts. Fading takes a few pictures, so jumps may be that long.
fn jump(values: &[f32]) -> Option<usize> {
    let rise = |from: usize, to: usize| values[to] - values[from];
    // What the same time would bring if it went on as in these pictures.
    let pace = |from: usize, to: usize, length: usize| match to - from {
        0 => 0.,
        n => rise(from, to) * length as f32 / n as f32,
    };
    let end = values.len() - 1;
    let mut best = (SUDDEN, None);
    for length in [1, 2, 3, 5, 8] {
        for from in 0..(end + 1).saturating_sub(length) {
            let to = from + length;
            // The closer to the picture that is compared with, the more alike they all are.
            if length > 1 && to == end {
                continue;
            }
            let before = pace(from.saturating_sub(length), from, length);
            let after = pace(to, (to + length).min(end), length);
            let sudden = rise(from, to) - before.max(after).max(0.) - 0.02 * (length - 1) as f32;
            if sudden > best.0 {
                let middle = (values[from] + values[to]) / 2.;
                let first = (from + 1..=to).find(|i| values[*i] >= middle);
                best = (sudden, first);
            }
        }
    }
    best.1
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_sudden_change_is_one() {
        // A cut, right after the first picture too and right before the last.
        assert_eq!(jump(&[0., 0.1, 0.1, 0.9, 0.95, 1.]), Some(3));
        assert_eq!(jump(&[0., 0.6, 0.62, 0.65, 0.7, 0.8, 0.9, 1.]), Some(1));
        assert_eq!(jump(&[0., 0.05, 0.1, 0.12, 1.]), Some(4));
        // Fading in counts from its middle.
        assert_eq!(jump(&[0., 0., 0.1, 0.4, 0.7, 0.95, 1., 1.]), Some(4));
        // The picture behind moves: more and more is alike, and nothing happens at once.
        assert_eq!(
            jump(&[0., 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.]),
            None
        );
        assert_eq!(jump(&[0.3, 0.3, 0.32, 0.3]), None);
        // Letters on such a picture.
        let moving = [
            0.02, 0.08, 0.12, 0.15, 0.38, 0.4, 0.44, 0.5, 0.58, 0.7, 0.85, 1.,
        ];
        assert_eq!(jump(&moving), Some(4));
    }
}
