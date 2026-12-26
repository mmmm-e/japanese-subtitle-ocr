//! Colours of burned-in subtitles, read from the picture itself; the OCR models return text only.
//!
//! Lettering is a colour whose edges almost everywhere meet one and the same other colour, its
//! outline. Scenery rarely does that, and it moves while the subtitle stays, which removes most
//! of it beforehand.
use crate::{
    check,
    doubt::{self, Lettering},
    has_failed, Segment,
};
use anyhow::Result;
use image::RgbImage;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub type Rgb = [u8; 3];
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextColors {
    pub fill: Rgb,
    pub outline: Rgb,
    /// Width of the outline in thousandths of the letter height, if it could be measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u16>,
}
/// Words in a subtitle that stand out from its usual colours.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accent {
    pub text: String,
    /// How many times the same words occur before this one.
    #[serde(default, skip_serializing_if = "is_first")]
    pub nth: usize,
    pub colors: TextColors,
}
fn is_first(nth: &usize) -> bool {
    *nth == 0
}
impl Accent {
    /// Marks the words at a byte position of the text.
    pub fn at(text: &str, range: std::ops::Range<usize>, colors: TextColors) -> Self {
        let word = &text[range.clone()];
        Self {
            nth: places(text, word).take_while(|&i| i < range.start).count(),
            text: word.into(),
            colors,
        }
    }
}
fn places<'a>(text: &'a str, word: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.char_indices()
        .map(|(i, _)| i)
        .filter(move |&i| !word.is_empty() && text[i..].starts_with(word))
}
/// Splits a text where the colours change. Each part names the accent it belongs to; words
/// that are no longer in the text are skipped.
pub fn spans(text: &str, accents: &[Accent]) -> Vec<(std::ops::Range<usize>, Option<usize>)> {
    let mut taken: Vec<(std::ops::Range<usize>, Option<usize>)> = Vec::new();
    for (index, accent) in accents.iter().enumerate() {
        let free: Vec<_> = places(text, &accent.text)
            .map(|i| i..i + accent.text.len())
            .enumerate()
            .filter(|(_, r)| {
                taken
                    .iter()
                    .all(|(t, _)| r.end <= t.start || t.end <= r.start)
            })
            .collect();
        let same = free.iter().find(|(nth, _)| *nth == accent.nth);
        if let Some((_, range)) = same.or(free.first()) {
            taken.push((range.clone(), Some(index)));
        }
    }
    taken.sort_by_key(|t| t.0.start);
    let mut out = Vec::new();
    let mut at = 0;
    for (range, index) in taken {
        if at < range.start {
            out.push((at..range.start, None));
        }
        at = range.end;
        out.push((range, index));
    }
    if at < text.len() {
        out.push((at..text.len(), None));
    }
    out
}
/// Emphasises the words at a byte position of the text. Words chosen there before lend their
/// colours if the choice goes beyond them, and otherwise keep what it leaves of them.
pub fn emphasise(row: &mut Segment, range: std::ops::Range<usize>) {
    let placed = spans(&row.text, &row.accents).into_iter();
    let met: Vec<_> = placed
        .filter_map(|(old, index)| Some((old, index?)))
        .filter(|(old, _)| old.start < range.end && range.start < old.end)
        .map(|(old, index)| (old, index, row.accents[index].colors))
        .collect();
    let within = |old: &std::ops::Range<usize>| range.start <= old.start && old.end <= range.end;
    let lent = met.iter().find(|(old, ..)| within(old)).map(|m| m.2);
    let mut index = 0;
    row.accents.retain(|_| {
        index += 1;
        met.iter().all(|m| m.1 != index - 1)
    });
    for (old, _, colors) in met {
        for rest in [old.start..range.start, range.end..old.end] {
            let words = row.text.get(rest.clone()).unwrap_or_default();
            let start = rest.start + words.len() - words.trim_start().len();
            let words = words.trim();
            if !words.is_empty() {
                let rest = start..start + words.len();
                row.accents.push(Accent::at(&row.text, rest, colors));
            }
        }
    }
    let colors = lent.unwrap_or_else(|| {
        // Words that were left behind by a new text give theirs to the next choice.
        let left = row.accents.iter().position(|a| !row.text.contains(&a.text));
        left.map_or(
            TextColors {
                fill: [255, 230, 0],
                ..row.colors.unwrap_or_default()
            },
            |i| row.accents.remove(i).colors,
        )
    });
    row.accents.push(Accent::at(&row.text, range, colors));
}
#[derive(Clone, Debug)]
pub struct Candidate {
    pub colors: TextColors,
    /// Length of the matching letter edges, reduced where the outline is interrupted.
    pub score: f32,
    /// The letters, or pieces of letters, in these colours.
    parts: Vec<Part>,
    /// The same picture read the other way round, with the outline as the letters.
    mirror: Option<Box<Candidate>>,
}
#[derive(Clone, Copy, Debug)]
struct Part {
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    edge: f32,
    area: f32,
}
impl Part {
    /// How thick the strokes are.
    fn stroke(&self) -> f32 {
        self.area / self.edge
    }
    fn height(&self) -> f32 {
        self.bottom - self.top
    }
    fn middle(&self) -> f32 {
        (self.top + self.bottom) / 2.
    }
}

impl Default for TextColors {
    fn default() -> Self {
        Self {
            fill: [255; 3],
            outline: [0; 3],
            width: None,
        }
    }
}
/// Colours further apart than this are different colours, not noise of the same one.
const SAME: i32 = 60;
/// Lettering stands out from its outline at least this much; shading does not.
const DISTINCT: i32 = 100;
/// Letters reach about 0.2 here and outlines 0.9; measured on samples with known colours.
const HOLLOW: f32 = 0.5;
const MAX_WIDTH: u32 = 1920;
const NONE: u8 = u8::MAX;

fn distance2(a: Rgb, b: Rgb) -> i32 {
    (0..3).map(|c| (a[c] as i32 - b[c] as i32).pow(2)).sum()
}
/// Average picture, and which pixels kept their colour in all of them.
fn combine(images: &[RgbImage]) -> (Vec<Rgb>, Vec<bool>) {
    let base = &images[images.len() / 2];
    let same: Vec<_> = images
        .iter()
        .filter(|i| i.dimensions() == base.dimensions())
        .collect();
    let mut mean = Vec::with_capacity(base.pixels().len());
    let mut stable = Vec::with_capacity(base.pixels().len());
    let raws: Vec<&[u8]> = same.iter().map(|i| i.as_raw().as_slice()).collect();
    // One picture may show a cut or a fade.
    let needed = raws.len() - (raws.len() >= 4) as usize;
    for (i, p) in base.pixels().enumerate() {
        let mut sum = [0u32; 3];
        let mut agree = 0;
        for raw in &raws {
            let v = &raw[i * 3..i * 3 + 3];
            if (0..3).all(|c| v[c].abs_diff(p.0[c]) <= 36) {
                agree += 1;
                (0..3).for_each(|c| sum[c] += v[c] as u32);
            }
        }
        mean.push(sum.map(|s| (s / agree) as u8));
        stable.push(agree as usize >= needed);
    }
    // A moving or fading subtitle is not steady anywhere; judge that one picture alone.
    if stable.iter().filter(|s| **s).count() * 200 < stable.len() {
        return (
            base.pixels().map(|p| p.0).collect(),
            vec![true; stable.len()],
        );
    }
    (mean, stable)
}
/// Grows a mask by `r` pixels in every direction.
fn grow(mask: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    let mut wide = vec![false; mask.len()];
    for y in 0..h {
        for x in (0..w).filter(|x| mask[y * w + x]) {
            wide[y * w + x.saturating_sub(r)..=y * w + (x + r).min(w - 1)].fill(true);
        }
    }
    let mut out = vec![false; mask.len()];
    for y in 0..h {
        for v in y.saturating_sub(r)..=(y + r).min(h - 1) {
            for x in 0..w {
                out[v * w + x] |= wide[y * w + x];
            }
        }
    }
    out
}
/// The most common distinct colours next to hard edges.
fn palette(pixels: &[Rgb], usable: &[bool], flat: &[bool]) -> Vec<Rgb> {
    let bin = |p: Rgb| (p[0] as usize >> 3) << 10 | (p[1] as usize >> 3) << 5 | p[2] as usize >> 3;
    let mut counts = vec![[0u32; 2]; 1 << 15];
    for (i, p) in pixels.iter().enumerate().filter(|(i, _)| usable[*i]) {
        counts[bin(*p)][0] += 1;
        counts[bin(*p)][1] += flat[i] as u32;
    }
    let total: u32 = counts.iter().map(|c| c[0]).sum();
    let mut bins: Vec<(u32, u32, Rgb)> = Vec::new();
    for i in (0..counts.len()).filter(|&i| counts[i][0] > 0) {
        let at = [i >> 10, i >> 5 & 31, i & 31];
        let mut n = [0; 2];
        for r in at[0].saturating_sub(1)..=(at[0] + 1).min(31) {
            for g in at[1].saturating_sub(1)..=(at[1] + 1).min(31) {
                for b in at[2].saturating_sub(1)..=(at[2] + 1).min(31) {
                    let c = counts[r << 10 | g << 5 | b];
                    n = [n[0] + c[0], n[1] + c[1]];
                }
            }
        }
        bins.push((n[0], n[1], at.map(|v| (v * 8 + 4) as u8)));
    }
    bins.sort_by_key(|b| std::cmp::Reverse(*b));
    let mut picked: Vec<Rgb> = Vec::new();
    for (n, even, color) in bins {
        if picked.len() == 24 || n * 400 < total {
            break;
        }
        // Where two colours meet, their mixtures are common too but never cover an area.
        let mixture = || {
            let pairs = picked
                .iter()
                .flat_map(|a| picked.iter().map(move |b| (*a, *b)));
            pairs
                .filter(|(a, b)| a < b)
                .any(|(a, b)| between(a, b, color))
        };
        if picked.iter().all(|p| distance2(*p, color) > 48 * 48) && (even * 8 > n || !mixture()) {
            picked.push(color);
        }
    }
    picked
}
/// Whether `c` is close to a mixture of `a` and `b`.
fn between(a: Rgb, b: Rgb, c: Rgb) -> bool {
    let f = |p: Rgb| p.map(|v| v as f32);
    let (a, b, c) = (f(a), f(b), f(c));
    let dot = |u: [f32; 3], v: [f32; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    let sub = |u: [f32; 3], v: [f32; 3]| [u[0] - v[0], u[1] - v[1], u[2] - v[2]];
    let (ab, ac) = (sub(b, a), sub(c, a));
    let t = dot(ab, ac) / dot(ab, ab).max(1.);
    let off = sub(ac, ab.map(|v| v * t));
    (0.0..=1.0).contains(&t) && dot(off, off) < 34. * 34.
}
fn median(mut values: Vec<Rgb>) -> Option<Rgb> {
    if values.is_empty() {
        return None;
    }
    let mid = values.len() / 2;
    let mut out = [0; 3];
    for (c, v) in out.iter_mut().enumerate() {
        values.select_nth_unstable_by_key(mid, |p| p[c]);
        *v = values[mid][c];
    }
    Some(out)
}
/// A connected area of one colour.
struct Blob {
    label: u8,
    area: u32,
    edge: u32,
    rim: u32,
    /// Left, top, right, bottom.
    bounds: [usize; 4],
    /// Edge pixels close to each neighbouring blob and each neighbouring colour.
    meets: Vec<(u32, u32)>,
    colors: Vec<(u8, u32)>,
}
fn count<K: PartialEq + Copy>(list: &mut Vec<(K, u32)>, key: K) {
    match list.iter_mut().find(|(k, _)| *k == key) {
        Some((_, n)) => *n += 1,
        None => list.push((key, 1)),
    }
}
/// Splits the labelled picture into blobs and records what each one borders on.
fn blobs(labels: &[u8], w: usize, h: usize, reach: usize) -> (Vec<Blob>, Vec<u32>) {
    let mut ids = vec![u32::MAX; labels.len()];
    let mut blobs: Vec<Blob> = Vec::new();
    let mut stack = Vec::new();
    for start in 0..labels.len() {
        if labels[start] == NONE || ids[start] != u32::MAX {
            continue;
        }
        let (label, id) = (labels[start], blobs.len() as u32);
        let mut blob = Blob {
            label,
            area: 0,
            edge: 0,
            rim: 0,
            bounds: [w, h, 0, 0],
            meets: Vec::new(),
            colors: Vec::new(),
        };
        ids[start] = id;
        stack.push(start);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            blob.area += 1;
            let b = blob.bounds;
            blob.bounds = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
            let mut visit = |j: usize| {
                if labels[j] == label && ids[j] == u32::MAX {
                    ids[j] = id;
                    stack.push(j);
                }
            };
            if x > 0 {
                visit(i - 1);
            }
            if x + 1 < w {
                visit(i + 1);
            }
            if y > 0 {
                visit(i - w);
            }
            if y + 1 < h {
                visit(i + w);
            }
        }
        blobs.push(blob);
    }
    let (mut near_blobs, mut near_colors) = (Vec::new(), Vec::new());
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if ids[i] == u32::MAX {
                continue;
            }
            if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
                blobs[ids[i] as usize].rim += 1;
                continue;
            }
            let label = labels[i];
            if [i - 1, i + 1, i - w, i + w]
                .iter()
                .all(|&j| labels[j] == label)
            {
                continue;
            }
            // Look outwards only. Through a thin outline the letter is close on both sides.
            let (mut nx, mut ny) = (0i32, 0i32);
            for v in y.saturating_sub(2)..=(y + 2).min(h - 1) {
                for u in x.saturating_sub(2)..=(x + 2).min(w - 1) {
                    if ids[v * w + u] == ids[i] {
                        nx += x as i32 - u as i32;
                        ny += y as i32 - v as i32;
                    }
                }
            }
            let ahead = |u: usize, v: usize| {
                let (dx, dy) = (u as i32 - x as i32, v as i32 - y as i32);
                let dot = nx * dx + ny * dy;
                dot > 0 && 2 * dot * dot >= (nx * nx + ny * ny) * (dx * dx + dy * dy)
            };
            near_blobs.clear();
            near_colors.clear();
            for v in y.saturating_sub(reach)..=(y + reach).min(h - 1) {
                for u in x.saturating_sub(reach)..=(x + reach).min(w - 1) {
                    let j = v * w + u;
                    if labels[j] != NONE && labels[j] != label && ahead(u, v) {
                        if !near_blobs.contains(&ids[j]) {
                            near_blobs.push(ids[j]);
                        }
                        if !near_colors.contains(&labels[j]) {
                            near_colors.push(labels[j]);
                        }
                    }
                }
            }
            let blob = &mut blobs[ids[i] as usize];
            blob.edge += 1;
            for id in &near_blobs {
                count(&mut blob.meets, *id);
            }
            for color in &near_colors {
                count(&mut blob.colors, *color);
            }
        }
    }
    (blobs, ids)
}
/// Edge pixels of a blob that face a hole in it rather than its surroundings.
fn hole_edge(ids: &[u32], id: u32, bounds: [usize; 4], w: usize) -> u32 {
    let [left, top, right, bottom] = bounds;
    // One pixel of margin on every side joins all the surroundings.
    let (bw, bh) = (right - left + 3, bottom - top + 3);
    let own = |x: usize, y: usize| {
        (1..bw - 1).contains(&x)
            && (1..bh - 1).contains(&y)
            && ids[(top + y - 1) * w + left + x - 1] == id
    };
    let mut outside = vec![false; bw * bh];
    let mut stack = vec![(0usize, 0usize)];
    outside[0] = true;
    while let Some((x, y)) = stack.pop() {
        // Straight steps only, so that a diagonal gap does not open a hole.
        let steps = [
            (x.wrapping_sub(1), y),
            (x + 1, y),
            (x, y.wrapping_sub(1)),
            (x, y + 1),
        ];
        for (u, v) in steps {
            if u < bw && v < bh && !outside[v * bw + u] && !own(u, v) {
                outside[v * bw + u] = true;
                stack.push((u, v));
            }
        }
    }
    let mut total = 0;
    for y in 1..bh - 1 {
        for x in (1..bw - 1).filter(|&x| own(x, y)) {
            let around = [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)];
            let mut open = around.iter().filter(|(u, v)| !own(*u, *v)).peekable();
            total += (open.peek().is_some() && open.all(|(u, v)| !outside[v * bw + u])) as u32;
        }
    }
    total
}
/// Likely lettering in pictures of one subtitle, best first.
pub fn candidates(images: &[RgbImage]) -> Vec<Candidate> {
    if images.is_empty() || images.iter().any(|i| i.width() < 16 || i.height() < 16) {
        return Vec::new();
    }
    let shrunk: Vec<RgbImage>;
    let images = if images[0].width() > MAX_WIDTH {
        shrunk = images
            .iter()
            .map(|i| {
                let h = (i.height() * MAX_WIDTH / i.width()).max(16);
                image::imageops::thumbnail(i, MAX_WIDTH, h)
            })
            .collect();
        &shrunk[..]
    } else {
        images
    };
    let (w, h) = (images[0].width() as usize, images[0].height() as usize);
    let (pixels, stable) = combine(images);
    let mut edges = vec![false; pixels.len()];
    let mut flat = vec![false; pixels.len()];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            edges[i] = distance2(pixels[i], pixels[i + 1]) > 40 * 40
                || distance2(pixels[i], pixels[i + w]) > 40 * 40;
            flat[i] = (0..9)
                .all(|k| distance2(pixels[i], pixels[i + k % 3 + k / 3 * w - w - 1]) <= 30 * 30);
        }
    }
    let near = grow(&edges, w, h, 4);
    let usable: Vec<bool> = stable.iter().zip(&near).map(|(a, b)| *a && *b).collect();
    let colors = palette(&pixels, &usable, &flat);
    let labels: Vec<u8> = pixels
        .iter()
        .zip(&stable)
        .map(|(p, s)| {
            let near = (0..colors.len()).min_by_key(|&c| distance2(*p, colors[c]));
            near.filter(|&c| *s && distance2(*p, colors[c]) <= SAME * SAME)
                .map_or(NONE, |c| c as u8)
        })
        .collect();
    let reach = (w / 400).max(3);
    let (blobs, ids) = blobs(&labels, w, h, reach);
    // The colour around each blob, if one goes (almost) all the way round.
    let around: Vec<Option<(u8, f32)>> = blobs
        .iter()
        .map(|b| {
            if b.area < 12 || b.edge < 10 || b.rim * 5 > b.edge {
                return None;
            }
            let own = colors[b.label as usize];
            let distinct = b
                .colors
                .iter()
                .filter(|(c, _)| distance2(own, colors[*c as usize]) >= DISTINCT * DISTINCT);
            let (color, n) = distinct.max_by_key(|(_, n)| *n)?;
            let share = *n as f32 / b.edge as f32;
            (share >= 0.8).then_some((*color, share))
        })
        .collect();
    let n = colors.len();
    // For each pair of colours: edge length of the enclosed blobs, and how much of it is holes.
    let mut length = vec![0f32; n * n];
    let mut holes = vec![0f32; n * n];
    for (id, (b, color)) in blobs.iter().zip(&around).enumerate() {
        let Some((color, share)) = color else {
            continue;
        };
        let stroke = b.area as f32 / b.edge as f32 / (h as f32 * 0.06);
        let weight = share / (1. + stroke * stroke);
        let pair = b.label as usize * n + *color as usize;
        length[pair] += b.edge as f32 * weight;
        holes[pair] += hole_edge(&ids, id as u32, b.bounds, w) as f32 * weight;
    }
    let mut found: Vec<(usize, usize, f32, f32)> = Vec::new();
    for a in 0..n {
        for b in 0..n {
            let (long, short) = (length[a * n + b], length[b * n + a]);
            if a == b || long < 100. || long < short {
                continue;
            }
            // With a second outline outside, the first one is enclosed as well. Its edge is
            // largely holes in the shape of the letters, and those letters count here too.
            let inner = short.max(long / 2.);
            if holes[a * n + b] + short * 0.65 > long * HOLLOW {
                found.push((b, a, inner, long));
            } else {
                found.push((a, b, long, if short < 60. { 0. } else { inner }));
            }
        }
    }
    found.sort_by(|a, b| b.2.total_cmp(&a.2));
    found.truncate(6);
    let read = |f: usize, o: usize, score: f32| {
        let is_letter = |id: usize| {
            blobs[id].label as usize == f && around[id].is_some_and(|(c, _)| c as usize == o)
        };
        let letters: Vec<bool> = ids
            .iter()
            .map(|&id| id != u32::MAX && is_letter(id as usize))
            .collect();
        let parts = (0..blobs.len()).filter(|&id| is_letter(id)).map(|id| {
            let [left, top, right, bottom] = blobs[id].bounds.map(|v| v as f32);
            Part {
                left,
                right: right + 1.,
                top,
                bottom: bottom + 1.,
                edge: blobs[id].edge as f32,
                area: blobs[id].area as f32,
            }
        });
        let outline = grow(&letters, w, h, reach * 2);
        // Compression blurs colours into each other, so prefer pixels inside the strokes.
        // Lines too thin to have an inside are cleanest where they differ most from the
        // colour next to them.
        let color = |chosen: &dyn Fn(usize) -> bool, beside: Rgb| {
            let mut all: Vec<Rgb> = Vec::new();
            let mut even: Vec<Rgb> = Vec::new();
            for i in (0..pixels.len()).filter(|&i| chosen(i)) {
                all.push(pixels[i]);
                if flat[i] {
                    even.push(pixels[i]);
                }
            }
            if even.len() >= 40 && even.len() * 12 >= all.len() {
                return median(even);
            }
            all.sort_unstable_by_key(|p| std::cmp::Reverse(distance2(*p, beside)));
            all.truncate((all.len() / 5).max(1));
            median(all)
        };
        let fill = color(&|i| letters[i], colors[o])?;
        let outline = color(&|i| outline[i] && labels[i] as usize == o, fill)?;
        let parts: Vec<Part> = parts.collect();
        let size = character_size(&parts)?;
        let width = outline_width(&pixels, &letters, w, size, fill, outline);
        Some(Candidate {
            colors: TextColors {
                fill,
                outline,
                width: width.map(|px| (px / size * 1000.).round() as u16),
            },
            score,
            parts,
            mirror: None,
        })
    };
    found
        .into_iter()
        .filter_map(|(f, o, score, reverse)| {
            let mut best = read(f, o, score)?;
            if reverse > 0. {
                best.mirror = read(o, f, reverse).map(Box::new);
            }
            Some(best)
        })
        .collect()
}
/// How far the outline reaches from the letters, in pixels. Looks straight out from many places
/// along the edges and takes the usual distance to where the next colour begins.
fn outline_width(
    pixels: &[Rgb],
    letters: &[bool],
    w: usize,
    size: f32,
    fill: Rgb,
    outline: Rgb,
) -> Option<f32> {
    const STEP: f32 = 0.5;
    let h = pixels.len() / w;
    // Between pixels, so that the edges are found more finely than whole pixels.
    let at = |x: f32, y: f32| -> Option<Rgb> {
        if x < 0. || y < 0. || x >= (w - 1) as f32 || y >= (h - 1) as f32 {
            return None;
        }
        let (i, fx, fy) = (y as usize * w + x as usize, x.fract(), y.fract());
        let mut out = [0; 3];
        for (c, v) in out.iter_mut().enumerate() {
            let row = |i: usize| pixels[i][c] as f32 * (1. - fx) + pixels[i + 1][c] as f32 * fx;
            *v = (row(i) * (1. - fy) + row(i + w) * fy).round() as u8;
        }
        Some(out)
    };
    let edges: Vec<usize> = (2 * w..pixels.len().saturating_sub(2 * w))
        .filter(|&i| letters[i] && (2..w - 2).contains(&(i % w)))
        .filter(|&i| [i - 1, i + 1, i - w, i + w].iter().any(|&j| !letters[j]))
        .collect();
    let measure = |i: usize| -> Option<f32> {
        let (mut nx, mut ny) = (0f32, 0f32);
        for k in 0..25 {
            if letters[i + k % 5 + k / 5 * w - 2 * w - 2] {
                nx -= (k % 5) as f32 - 2.;
                ny -= (k / 5) as f32 - 2.;
            }
        }
        let length = nx.hypot(ny);
        if length < 1. {
            return None;
        }
        let (nx, ny) = (nx / length, ny / length);
        let (x, y) = ((i % w) as f32, (i / w) as f32);
        let look = |step: usize| {
            let t = step as f32 * STEP;
            at(x + nx * t, y + ny * t)
        };
        let last = (size * 0.45 / STEP) as usize;
        let start = (0..(size * 0.1 / STEP) as usize + 6)
            .find(|&s| look(s).is_some_and(|c| distance2(c, outline) < distance2(c, fill)))?;
        // The purest point of the outline. Thin ones never reach its full colour.
        let off = |s: usize| look(s).map_or(i32::MAX, |c| distance2(c, outline));
        let pure =
            (start..last).find(|&s| off(s) <= 40 * 40 || (1..4).all(|k| off(s + k) > off(s)))?;
        let limit = (off(pure) as f32).sqrt() + SAME as f32;
        let left = (pure..last).find(|&s| off(s) as f32 > limit * limit)?;
        // What follows once the blur is over. Another letter means a gap filled by the outline.
        let beyond = left + (1.5 / STEP) as usize;
        let color = look(beyond)?;
        let t = beyond as f32 * STEP;
        let place = (y + ny * t).round() as usize * w + (x + nx * t).round() as usize;
        if letters[place] || distance2(color, outline) < SAME * SAME {
            return None;
        }
        let end = (pure..=beyond)
            .find(|&s| look(s).is_some_and(|c| distance2(c, color) < distance2(c, outline)))?;
        Some((end - start) as f32 * STEP)
    };
    let every = edges.len() / 3000 + 1;
    let mut widths: Vec<f32> = edges
        .iter()
        .step_by(every)
        .filter_map(|&i| measure(i))
        .collect();
    if widths.len() < 20 {
        return None;
    }
    widths.sort_by(f32::total_cmp);
    let middle = &widths[widths.len() / 4..=widths.len() * 3 / 4];
    // Against scenery in nearly the same colour the outline has no clear end.
    let spread = middle[middle.len() - 1] - middle[0];
    if spread > (middle[middle.len() / 2] * 0.6).max(2.) {
        return None;
    }
    Some(middle.iter().sum::<f32>() / middle.len() as f32)
}
/// A single picture can leave open which of two colours is the letter. The rest of the video
/// decides: a speaker's style returns the right way round far more often.
fn settle(readings: &mut [Vec<Candidate>]) {
    let mut styles: Vec<(TextColors, f32)> = Vec::new();
    for found in readings.iter() {
        for c in found {
            let share = c.score / found[0].score;
            match styles.iter_mut().find(|(s, _)| alike(*s, c.colors)) {
                Some((_, n)) => *n += share,
                None => styles.push((c.colors, share)),
            }
        }
    }
    let seen = |c: TextColors| {
        let of = styles.iter().filter(|(s, _)| alike(*s, c));
        of.map(|(_, n)| *n).fold(0., f32::max)
    };
    for found in readings.iter_mut() {
        for c in found.iter_mut() {
            let usual = seen(c.colors);
            if let Some(mirror) = c.mirror.take().filter(|m| seen(m.colors) > usual * 1.5) {
                *c = *mirror;
            }
        }
        found.sort_by(|a, b| b.score.total_cmp(&a.score));
    }
}
/// Two readings of the same style differ by blur and noise only.
fn alike(a: TextColors, b: TextColors) -> bool {
    distance2(a.fill, b.fill) <= 60 * 60 && distance2(a.outline, b.outline) <= 75 * 75
}
/// Compression rarely keeps pure white and black exact.
fn clean(c: Rgb) -> Rgb {
    if c.iter().all(|v| *v >= 238) {
        [255; 3]
    } else if c.iter().all(|v| *v <= 22) {
        [0; 3]
    } else {
        c
    }
}
/// Picks one style per subtitle. Emphasised words change from line to line while the speaker's
/// style returns, so a style seen in many subtitles wins between close readings, and all
/// subtitles of one style get exactly the same colours.
fn choose(readings: &[Vec<Candidate>]) -> Vec<Option<(usize, TextColors)>> {
    /// Readings much weaker than the best one of the same subtitle are scenery.
    const CLOSE: f32 = 0.25;
    /// A lone reading needs this much edge to be trusted.
    const CLEAR: f32 = 300.;
    let share = |of: &[Candidate], c: &Candidate| c.score / of[0].score;
    let mut styles: Vec<(TextColors, f32)> = Vec::new();
    // Emphasis needs usual text beside it, so a style seen on its own is a usual one.
    let mut alone: Vec<f32> = Vec::new();
    let mut style_of: Vec<Vec<usize>> = Vec::new();
    for found in readings {
        let mut used = Vec::new();
        for c in found.iter().filter(|c| share(found, c) >= CLOSE) {
            let known = styles.iter().position(|(s, _)| alike(*s, c.colors));
            let style = known.unwrap_or_else(|| {
                styles.push((c.colors, 0.));
                alone.push(0.);
                styles.len() - 1
            });
            if !used.contains(&style) {
                styles[style].1 += share(found, c);
                let company = found
                    .iter()
                    .any(|o| (belongs(o, c) || belongs(c, o)) && o.score > c.score * 0.12);
                if !company && share(found, c) > 0.9 {
                    alone[style] += 1.;
                }
            }
            used.push(style);
        }
        style_of.push(used);
    }
    // Speakers mostly share the colour of the letters and differ in the outline.
    let alone: Vec<f32> = styles
        .iter()
        .map(|(style, _)| {
            let same = styles.iter().zip(&alone);
            let same = same.filter(|((s, _), _)| similar(s.fill, style.fill));
            same.map(|(_, n)| n).sum()
        })
        .collect();
    let most_alone = alone.iter().copied().fold(1., f32::max);
    let picked: Vec<Option<(usize, usize)>> = readings
        .iter()
        .zip(&style_of)
        .map(|(found, used)| {
            let value = |i: usize| {
                let common = 1. + styles[used[i]].1.max(1.).ln();
                share(found, &found[i]) * common * (1. + 2. * alone[used[i]] / most_alone)
            };
            let best = (0..used.len()).max_by(|a, b| value(*a).total_cmp(&value(*b)))?;
            let trusted = found[best].score >= CLEAR || styles[used[best]].1 >= 2.;
            trusted.then_some((best, used[best]))
        })
        .collect();
    let members: Vec<_> = readings
        .iter()
        .zip(&picked)
        .filter_map(|(found, p)| p.map(|(best, style)| (style, found[best].colors)))
        .collect();
    picked
        .iter()
        .map(|p| {
            let (best, style) = (*p)?;
            let same = members.iter().filter(|m| m.0 == style).map(|m| m.1);
            Some((best, common(same.collect())?))
        })
        .collect()
}
/// The colours several readings of one style agree on.
fn common(readings: Vec<TextColors>) -> Option<TextColors> {
    let (fills, outlines) = readings.iter().map(|c| (c.fill, c.outline)).unzip();
    let mut widths: Vec<u16> = readings.iter().filter_map(|c| c.width).collect();
    widths.sort_unstable();
    Some(TextColors {
        fill: clean(median(fills)?),
        outline: clean(median(outlines)?),
        width: widths.get(widths.len() / 2).copied(),
    })
}
/// Outline width for colours without a measured one: wide enough to show the colour.
const WIDTH: u16 = 180;
/// The outline width of subtitles without their own: the usual one of the video, so that all
/// look alike. None if there are no colours at all.
pub fn usual_width(rows: &[Segment]) -> Option<u16> {
    let colored = |r: &Segment| r.colors.is_some() || !r.accents.is_empty();
    if !rows.iter().any(colored) {
        return None;
    }
    let mut widths: Vec<u16> = rows.iter().filter_map(|r| r.colors?.width).collect();
    widths.sort_unstable();
    Some(widths.get(widths.len() / 2).copied().unwrap_or(WIDTH))
}
/// Width of a character in the bold type used for subtitles, in character heights.
fn advance(c: char) -> f32 {
    match c {
        '1' | 'i' | 'l' | 'I' | '!' | '.' | ',' | '\'' | ':' => 0.45,
        ' ' | '　' => 0.35,
        c if c.is_ascii() => 0.72,
        _ => 1.,
    }
}
/// One line of lettering: where it is and which style every piece belongs to.
struct Line {
    middle: f32,
    size: f32,
    parts: Vec<(usize, Part)>,
}
impl Line {
    fn span(&self) -> (f32, f32) {
        let left = self.parts.iter().map(|p| p.1.left).fold(f32::MAX, f32::min);
        let right = self.parts.iter().map(|p| p.1.right).fold(0., f32::max);
        (left, right)
    }
}
/// Sorts letter pieces of all styles into lines, top to bottom. The usual style comes first.
fn lines(styles: &[&[Part]]) -> Vec<Line> {
    let mut parts: Vec<(usize, Part)> = Vec::new();
    for (style, of) in styles.iter().enumerate() {
        parts.extend(level(of).into_iter().map(|p| (style, p)));
    }
    // The usual style is the surest reading, so its letters say how large the others can be.
    let Some(size) = letter_size(parts.iter().filter(|p| p.0 == 0).map(|p| p.1)) else {
        return Vec::new();
    };
    let usual = parts.iter().filter(|p| p.0 == 0);
    let (area, edge) = usual.fold((0., 0.), |sum, p| (sum.0 + p.1.area, sum.1 + p.1.edge));
    let stroke: f32 = area / edge;
    parts.retain(|(style, p)| {
        // Scenery comes in patches rather than strokes.
        if *style != 0 && p.stroke() > stroke * 1.7 {
            return false;
        }
        let long_mark = p.right - p.left >= size * 0.4;
        let limit = if *style == 0 { 2.2 } else { 1.6 };
        (p.height() >= size * 0.12 || long_mark) && p.height() <= size * limit
    });
    parts.sort_by(|a, b| a.1.middle().total_cmp(&b.1.middle()));
    // Whole letters show where the lines are; dots and short strokes then join the nearest.
    let mut found: Vec<Line> = Vec::new();
    for (_, part) in parts.iter().filter(|p| p.1.height() >= size * 0.5) {
        match found.last_mut() {
            Some(l) if part.middle() - l.middle / l.size < size * 0.5 => {
                l.middle += part.middle() * part.edge;
                l.size += part.edge;
            }
            _ => found.push(Line {
                middle: part.middle() * part.edge,
                size: part.edge,
                parts: Vec::new(),
            }),
        }
    }
    for line in &mut found {
        line.middle /= line.size;
    }
    for part in parts {
        let away = |l: &Line| (l.middle - part.1.middle()).abs();
        let nearest = found.iter_mut().min_by(|a, b| away(a).total_cmp(&away(b)));
        if let Some(line) = nearest.filter(|l| away(l) < size * 0.7) {
            line.parts.push(part);
        }
    }
    for line in &mut found {
        line.size = letter_size(line.parts.iter().map(|p| p.1)).unwrap_or(size);
        // Scenery in the same colours lies apart from the text.
        line.parts.sort_by(|a, b| a.1.left.total_cmp(&b.1.left));
        let mut groups: Vec<Vec<(usize, Part)>> = Vec::new();
        let mut right = f32::MIN;
        for part in std::mem::take(&mut line.parts) {
            // A word that could not be read leaves a gap too, but then the usual style goes on.
            let usual = part.0 == 0 && part.1.height() >= size * 0.5;
            if part.1.left - right > size * if usual { 4. } else { 1.6 } {
                groups.push(Vec::new());
            }
            right = right.max(part.1.right);
            groups.last_mut().expect("first gap is wide").push(part);
        }
        let weight = |g: &Vec<(usize, Part)>| g.iter().map(|p| p.1.edge).sum::<f32>();
        line.parts = groups
            .into_iter()
            .max_by(|a, b| weight(a).total_cmp(&weight(b)))
            .unwrap_or_default();
    }
    let heaviest = found.iter().map(weight_of).fold(0., f32::max);
    found.retain(|l| weight_of(l) > heaviest * 0.12);
    found
}
fn weight_of(line: &Line) -> f32 {
    line.parts.iter().map(|p| p.1.edge).sum()
}
/// Height of a whole letter: the taller pieces, since most characters come in several.
fn letter_size(parts: impl Iterator<Item = Part>) -> Option<f32> {
    let mut heights: Vec<(f32, f32)> = parts.map(|p| (p.height(), p.edge)).collect();
    heights.sort_by(|a, b| b.0.total_cmp(&a.0));
    let total: f32 = heights.iter().map(|h| h.1).sum();
    let mut seen = 0.;
    heights.iter().find_map(|(height, edge)| {
        seen += edge;
        (seen >= total * 0.25).then_some(*height)
    })
}
/// Height of whole characters, with the pieces above and below each other put together.
fn character_size(parts: &[Part]) -> Option<f32> {
    let mut whole: Vec<Part> = Vec::new();
    for line in lines(&[parts]) {
        let first = whole.len();
        // The pieces of a line come from left to right.
        for (_, part) in line.parts {
            match whole[first..].last_mut() {
                Some(c) if part.left < c.right - (part.right - part.left) * 0.3 => {
                    c.right = c.right.max(part.right);
                    c.top = c.top.min(part.top);
                    c.bottom = c.bottom.max(part.bottom);
                    c.edge += part.edge;
                }
                _ => whole.push(part),
            }
        }
    }
    letter_size(whole.into_iter())
}
/// Straightens a style whose letters climb or fall along a single slanted line.
fn level(parts: &[Part]) -> Vec<Part> {
    let mut out = parts.to_vec();
    let Some(size) = letter_size(parts.iter().copied()) else {
        return out;
    };
    let whole: Vec<_> = parts.iter().filter(|p| p.height() >= size * 0.5).collect();
    let sum = |f: &dyn Fn(&Part) -> f32| whole.iter().map(|p| f(p) * p.edge).sum::<f32>();
    let weight = sum(&|_| 1.);
    let x = |p: &Part| (p.left + p.right) / 2.;
    let (mx, my) = (sum(&x) / weight, sum(&|p| p.middle()) / weight);
    let slope = sum(&|p| (x(p) - mx) * (p.middle() - my)) / sum(&|p| (x(p) - mx).powi(2)).max(1.);
    let left_over = sum(&|p| (p.middle() - my - slope * (x(p) - mx)).powi(2)) / weight;
    if whole.len() >= 4 && (0.03..0.4).contains(&slope.abs()) && left_over.sqrt() < size * 0.25 {
        for part in &mut out {
            let shift = slope * (x(part) - mx);
            part.top -= shift;
            part.bottom -= shift;
        }
    }
    out
}
fn similar(a: Rgb, b: Rgb) -> bool {
    distance2(a, b) <= 90 * 90
}
/// Whether `c` can be lettering in the same subtitle as `usual`, rather than scenery.
fn belongs(c: &Candidate, usual: &Candidate) -> bool {
    let share = c.score / usual.score;
    let (fill, outline, style) = (c.colors.fill, c.colors.outline, usual.colors);
    let kept = distance2(outline, style.outline) <= 45 * 45;
    if similar(fill, style.outline) {
        return false;
    }
    if similar(fill, style.fill) {
        // Another speaker has the same letters in another outline. Pale scenery looks like
        // that too, but never adds up to a comparable amount of lettering.
        return !similar(outline, style.outline) && share > 0.3;
    }
    // Emphasis changes the letters and keeps the outline, or puts the usual letter colour
    // around them.
    (kept || similar(outline, style.fill)) && share > 0.04
}
/// Pieces of text that are never coloured in part: numbers, Latin words, and characters with
/// the small letters or long marks that follow them.
fn units(chars: &[char], range: std::ops::Range<usize>) -> Vec<std::ops::Range<usize>> {
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    for i in range.clone() {
        let c = chars[i];
        let joined = i > range.start
            && ("ーゃゅょぁぃぅぇぉャュョァィゥェォ".contains(c)
                || c.is_ascii_alphanumeric() && chars[i - 1].is_ascii_alphanumeric());
        match out.last_mut() {
            Some(unit) if joined => unit.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out
}
/// Lays the text over the lines in the picture. Returns the style of every character and how
/// much lettering of each style was used.
fn lay_out(chars: &[char], parts: &[&[Part]]) -> Option<(Vec<usize>, Vec<f32>)> {
    let lines = lines(parts);
    let rows = split(chars, &lines)?;
    let mut style_at = vec![0usize; chars.len()];
    let mut inside = vec![0f32; parts.len()];
    for (line, range) in lines.iter().zip(&rows) {
        let total: f32 = chars[range.clone()].iter().map(|c| advance(*c)).sum();
        let (left, right) = line.span();
        let scale = (right - left) / total.max(0.1);
        let mut at = left;
        let mut read: Vec<(std::ops::Range<usize>, Option<usize>)> = Vec::new();
        for unit in units(chars, range.clone()) {
            let next = at + chars[unit.clone()].iter().map(|c| advance(*c)).sum::<f32>() * scale;
            let mut votes = vec![0f32; parts.len()];
            for (style, part) in &line.parts {
                let overlap = (part.right.min(next) - part.left.max(at)).max(0.);
                votes[*style] += part.edge * overlap / (part.right - part.left);
            }
            for (sum, vote) in inside.iter_mut().zip(&votes) {
                *sum += vote;
            }
            let best = (0..votes.len()).max_by(|a, b| votes[*a].total_cmp(&votes[*b]));
            read.push((unit, best.filter(|&b| votes[b] > line.size * 0.4)));
            at = next;
        }
        for (i, (unit, style)) in read.iter().enumerate() {
            let before = read[..i].iter().rev().find_map(|r| r.1).unwrap_or(0);
            // Spaces and thin marks show nothing; they go with what precedes them. A dense
            // character may be unreadable too, mostly in a colour that is rare in the picture.
            let thin = chars[unit.start].is_whitespace()
                || "、。，．,.…‥・！？!?「」『』（）()".contains(chars[unit.start]);
            let after = read[i + 1..].first().and_then(|r| r.1).unwrap_or(0);
            let guess = if thin || before != 0 { before } else { after };
            style_at[unit.clone()].fill(style.unwrap_or(guess));
        }
    }
    Some((style_at, inside))
}
/// Finds words in other colours by laying the text over the lines in the picture.
fn accents(text: &str, found: &[Candidate], base: usize, colors: TextColors) -> Vec<Accent> {
    let usual = found[base].colors;
    let others = (0..found.len()).filter(|&i| i != base && belongs(&found[i], &found[base]));
    let mut styles: Vec<usize> = std::iter::once(base).chain(others).collect();
    let chars: Vec<char> = text.chars().filter(|c| *c != '\r').collect();
    let usual_size = letter_size(found[base].parts.iter().copied()).unwrap_or(0.);
    // Colours that mostly lie elsewhere in the picture are scenery. Without them the lines
    // may end elsewhere, so the text is laid out again.
    let mut style_at = loop {
        let parts: Vec<&[Part]> = styles.iter().map(|&i| &found[i].parts[..]).collect();
        let Some((style_at, inside)) = lay_out(&chars, &parts) else {
            return Vec::new();
        };
        let kept: Vec<usize> = (0..styles.len())
            .filter(|&s| {
                let all: f32 = parts[s].iter().map(|p| p.edge).sum();
                let whole = letter_size(parts[s].iter().copied()).unwrap_or(0.);
                s == 0 || inside[s] > all * 0.5 && whole > usual_size * 0.45
            })
            .map(|s| styles[s])
            .collect();
        if kept.len() == styles.len() {
            break style_at;
        }
        styles = kept;
    };
    // Blur can split one colour into two readings.
    for style in 1..styles.len() {
        let first = (1..style).find(|&o| {
            similar(
                found[styles[o]].colors.fill,
                found[styles[style]].colors.fill,
            ) && !similar(found[styles[o]].colors.fill, usual.fill)
        });
        if let Some(first) = first {
            style_at
                .iter_mut()
                .filter(|s| **s == style)
                .for_each(|s| *s = first);
        }
    }
    let text: String = chars.iter().collect();
    let mut out: Vec<Accent> = Vec::new();
    let mut i = 0;
    let mut byte = 0;
    while i < chars.len() {
        let style = style_at[i];
        let (start, from) = (i, byte);
        while i < chars.len() && style_at[i] == style && chars[i] != '\n' {
            byte += chars[i].len_utf8();
            i += 1;
        }
        let word = &text[from..byte];
        let left = byte - word.trim_start().len();
        let word = word.trim();
        if style != 0 && !word.is_empty() {
            let own = found[styles[style]].colors;
            // The usual outline goes on around words that only change their letters.
            let mut new = if similar(own.outline, usual.outline) {
                colors
            } else {
                own
            };
            new.fill = clean(own.fill);
            new.outline = clean(new.outline);
            out.push(Accent::at(&text, left..left + word.len(), new));
        }
        if i == start {
            byte += chars[i].len_utf8();
            i += 1;
        }
    }
    out
}
/// Which characters each line in the picture holds. Uses the line breaks of the text when
/// their number matches, and otherwise shares the characters out by width.
fn split(chars: &[char], lines: &[Line]) -> Option<Vec<std::ops::Range<usize>>> {
    let mut rows: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0;
    for end in 0..=chars.len() {
        if end == chars.len() || chars[end] == '\n' {
            if chars[start..end].iter().any(|c| !c.is_whitespace()) {
                rows.push(start..end);
            }
            start = end + 1;
        }
    }
    if lines.is_empty() || rows.is_empty() {
        return None;
    }
    if rows.len() == lines.len() {
        return Some(rows);
    }
    if rows.len() > 1 {
        return None;
    }
    let row = rows[0].clone();
    let widths: Vec<f32> = lines
        .iter()
        .map(|l| (l.span().1 - l.span().0) / l.size)
        .collect();
    let total: f32 = chars[row.clone()].iter().map(|c| advance(*c)).sum();
    let scale = total / widths.iter().sum::<f32>();
    let (mut at, mut goal, mut i) = (0., 0., row.start);
    let mut out = Vec::new();
    for (n, width) in widths.iter().enumerate() {
        goal += width * scale;
        let start = i;
        while i < row.end && (n + 1 == widths.len() || at + advance(chars[i]) / 2. < goal) {
            at += advance(chars[i]);
            i += 1;
        }
        out.push(start..i);
    }
    Some(out)
}
/// Reads the lettering of every row, or None where there is no picture in colour to go by.
fn read(
    rows: &[Segment],
    images: impl Fn(&Segment) -> Vec<RgbImage> + Sync,
    c: &AtomicBool,
) -> Result<Vec<Option<Vec<Candidate>>>> {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 8));
    let next = AtomicUsize::new(0);
    let mut readings: Vec<(usize, Option<Vec<Candidate>>)> = std::thread::scope(|scope| {
        let work = || {
            let mut done = Vec::new();
            while !c.load(Ordering::Relaxed) {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(row) = rows.get(index) else { break };
                let pictures: Vec<_> = images(row).into_iter().filter(has_color).collect();
                let found = (!pictures.is_empty()).then(|| candidates(&pictures));
                done.push((index, found));
            }
            done
        };
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("colour reader"))
            .collect()
    });
    check(c)?;
    readings.sort_by_key(|r| r.0);
    Ok(readings.into_iter().map(|r| r.1).collect())
}
/// Reads the colours of every row from the pictures `images` returns for it. Rows whose
/// colours stay unclear, and rows without colour pictures, keep what they had.
pub fn colorize(
    rows: &mut [Segment],
    images: impl Fn(&Segment) -> Vec<RgbImage> + Sync,
    c: &AtomicBool,
) -> Result<()> {
    examine(rows, images, true, false, c)?;
    Ok(())
}
/// Looks at the pictures of every row once, for its colours, for doubts whether there is a
/// subtitle at all, or for both. Returns whether doubts could be told, see `doubt::judge`.
pub fn examine(
    rows: &mut [Segment],
    images: impl Fn(&Segment) -> Vec<RgbImage> + Sync,
    colors: bool,
    doubts: bool,
    c: &AtomicBool,
) -> Result<bool> {
    let found = read(rows, images, c)?;
    let seen: Vec<bool> = found.iter().map(Option::is_some).collect();
    let mut readings: Vec<_> = found.into_iter().map(Option::unwrap_or_default).collect();
    settle(&mut readings);
    let mut judged = false;
    if doubts {
        let shown: Vec<_> = readings
            .iter()
            .zip(seen)
            .map(|(found, seen)| seen.then(|| letterings(found)))
            .collect();
        judged = doubt::judge(rows, &shown);
    }
    if colors {
        for ((row, found), chosen) in rows.iter_mut().zip(&readings).zip(choose(&readings)) {
            if let Some((base, colors)) = chosen {
                row.colors = Some(colors);
                // A translation no longer lines up with the letters in the picture.
                if !row.edited || is_original(&row.text) {
                    row.accents = accents(&row.text, found, base, colors);
                }
            }
        }
        unify(rows);
    }
    // The mark of a failure is not what the picture shows.
    for row in rows.iter_mut().filter(|r| has_failed(&r.text)) {
        row.doubt = None;
        row.accents.clear();
    }
    Ok(judged)
}
/// Whether an edited text is still Japanese, as in the picture. Translations keep marks like
/// `・` and `ー`, and at times a Japanese word among their own letters.
fn is_original(text: &str) -> bool {
    let kana = |c| matches!(c, 'ぁ'..='ゖ' | 'ゝ'..='ゟ' | 'ァ'..='ヺ' | 'ヽ'..='ヿ');
    let hangul = |c| matches!(c, '가'..='힣' | 'ㄱ'..='ㆎ');
    text.chars().any(kana) && !text.chars().any(hangul)
}
/// What the picture shows of a subtitle: every style with what goes with it, strongest first.
fn letterings(found: &[Candidate]) -> Vec<Lettering> {
    let with = |i: usize| {
        let others = found.iter().enumerate();
        let others = others.filter(move |(k, c)| *k != i && belongs(c, &found[i]));
        others.map(|(_, c)| c.score).sum::<f32>()
    };
    let one = |(i, c): (usize, &Candidate)| Lettering {
        amount: c.score + with(i),
        height: character_size(&c.parts).unwrap_or(0.),
        colors: c.colors,
    };
    found.iter().enumerate().map(one).collect()
}
/// Whether two readings can be the same style, apart from blur and noise.
pub(crate) fn same_style(a: TextColors, b: TextColors) -> bool {
    alike(a, b)
}
/// Gives every reading of one emphasis style exactly the same colours.
fn unify(rows: &mut [Segment]) {
    let mut styles: Vec<(TextColors, Vec<TextColors>)> = Vec::new();
    let all = || rows.iter().flat_map(|r| &r.accents).map(|a| a.colors);
    for colors in all() {
        match styles.iter_mut().find(|(s, _)| alike(*s, colors)) {
            Some((_, same)) => same.push(colors),
            None => styles.push((colors, vec![colors])),
        }
    }
    let styles: Vec<_> = styles
        .into_iter()
        .filter_map(|(style, same)| Some((style, common(same)?)))
        .collect();
    for accent in rows.iter_mut().flat_map(|r| &mut r.accents) {
        let style = styles.iter().find(|(s, _)| alike(*s, accent.colors));
        accent.colors = style.map_or(accent.colors, |s| s.1);
    }
}
/// Repeats an edit made in one row on several: only the colour that was changed is copied, so
/// that selecting different speakers and changing the letters keeps their outlines.
pub fn repaint(
    rows: &mut [Segment],
    which: &[usize],
    before: Option<TextColors>,
    after: Option<TextColors>,
) {
    let before = before.unwrap_or_default();
    for &index in which {
        let Some(row) = rows.get_mut(index) else {
            continue;
        };
        let own = row.colors.unwrap_or_default();
        row.colors = after.map(|after| {
            let pick = |old, new, own| if old == new { own } else { new };
            TextColors {
                fill: pick(before.fill, after.fill, own.fill),
                outline: pick(before.outline, after.outline, own.outline),
                width: if before.width == after.width {
                    own.width
                } else {
                    after.width
                },
            }
        });
        // Emphasised words that share the outline follow it.
        let new = row.colors.unwrap_or_default();
        for accent in &mut row.accents {
            if (accent.colors.outline, accent.colors.width) == (own.outline, own.width) {
                accent.colors.outline = new.outline;
                accent.colors.width = new.width;
            }
        }
    }
}
/// Changes one emphasis style in the given rows.
pub fn repaint_accents(
    rows: &mut [Segment],
    which: &[usize],
    before: TextColors,
    after: TextColors,
) {
    for &index in which {
        let accents = rows.get_mut(index).map(|r| &mut r.accents);
        for accent in accents.into_iter().flatten() {
            if accent.colors == before {
                accent.colors = after;
            }
        }
    }
}
/// False for pictures stored after the grayscale option removed their colours.
fn has_color(image: &RgbImage) -> bool {
    image
        .pixels()
        .any(|p| p.0.iter().max().unwrap() - p.0.iter().min().unwrap() > 12)
}
/// The stored picture of a row and those of the readings merged into it.
pub fn stored_pictures(row: &Segment) -> Vec<RgbImage> {
    let mut paths = vec![&row.crop];
    for variant in &row.variants {
        if !paths.contains(&&variant.crop) {
            paths.push(&variant.crop);
        }
    }
    let open = |p: &&std::path::PathBuf| Some(image::open(p).ok()?.to_rgb8());
    paths.iter().take(5).filter_map(open).collect()
}
