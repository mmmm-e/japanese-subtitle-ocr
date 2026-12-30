//! Chooses the pictures of a video the model has to read. A subtitle stays for many pictures, so
//! first only about one a second is read. Where two of those say the same and the letters can be
//! seen in all the ones in between, those count as read. Otherwise the middle one is read, and so
//! on. Where nothing is written every picture is read, or a short subtitle would be missed.
use crate::{
    has_failed,
    timing::{NOISE, PIXELS},
    Frame, Recognition,
};
use std::{collections::BTreeSet, rc::Rc};

/// The longest time in seconds that is judged by its two ends. At 3 pictures a second they are
/// up to 0.375 s apart, and three steps should fit.
const APART: f64 = 1.15;
/// The most pictures it may span.
pub(crate) const STEP: usize = 10;

/// The area of a picture, small and grey.
pub(crate) struct Look {
    width: usize,
    pixels: Vec<u8>,
}
impl Look {
    pub fn new(area: &image::DynamicImage) -> Self {
        let (w, h) = (area.width(), area.height());
        let scale = (PIXELS / (w * h) as f32).sqrt().min(1.);
        let small = |side: u32| ((side as f32 * scale) as u32).max(1);
        let small = image::imageops::thumbnail(&area.to_luma8(), small(w), small(h));
        Self {
            width: small.width() as usize,
            pixels: small.into_raw(),
        }
    }
    /// Whether a pixel stands out from those around it, as at the edge of a stroke.
    fn stands_out(&self, p: usize) -> bool {
        const MUCH: u8 = 60;
        let (x, y) = (p % self.width, p / self.width);
        let columns = x.saturating_sub(1)..(x + 2).min(self.width);
        let rows = y.saturating_sub(1)..(y + 2).min(self.pixels.len() / self.width);
        let around = rows.flat_map(|y| {
            let row = &self.pixels[y * self.width..][columns.clone()];
            row.iter().copied()
        });
        let (low, high) = around.fold((255, 0), |(l, h), v| (v.min(l), v.max(h)));
        high - low >= MUCH
    }
    /// Whether what `first` and `last` have in common can be seen in all of `between` as well.
    /// Those two show the same subtitle.
    pub fn stays<'a>(
        first: &Self,
        last: &Self,
        mut between: impl Iterator<Item = &'a Self>,
    ) -> bool {
        let size = first.pixels.len();
        if last.pixels.len() != size {
            return false;
        }
        let alike = |p: &usize| first.pixels[*p].abs_diff(last.pixels[*p]) <= NOISE;
        let alike: Vec<_> = (0..size).filter(alike).collect();
        // Behind letters that do not move something else may stand still too. Then hardly
        // anything changes while they are there, and little when they go.
        let still = alike.len() * 5 >= size * 4;
        let most = if still { 0.03 } else { 0.3 };
        let edges = alike.into_iter();
        let edges = edges.filter(|p| first.stands_out(*p) && last.stands_out(*p));
        let edges: Vec<_> = edges.collect();
        // Too few to be letters.
        if edges.len() < 24 {
            return false;
        }
        between.all(|look| {
            let gone = |p: &&usize| look.pixels[**p].abs_diff(first.pixels[**p]) > NOISE;
            look.pixels.len() == size
                && edges.iter().filter(gone).count() as f32 <= edges.len() as f32 * most
        })
    }
}
pub(crate) struct Skim {
    apart: f64,
    /// What each picture says, as far as that is known.
    known: Vec<Option<Rc<Recognition>>>,
    /// The last picture that was asked for without knowing the ones around it.
    last: Option<usize>,
    /// Pictures between two others that differ.
    between: BTreeSet<usize>,
    /// Two pictures each, of which one or both are being read.
    open: Vec<(usize, usize)>,
}
impl Skim {
    /// Without `skip` every picture is read.
    pub fn new(skip: bool) -> Self {
        Self {
            apart: if skip { APART } else { 0. },
            known: Vec::new(),
            last: None,
            between: BTreeSet::new(),
            open: Vec::new(),
        }
    }
    /// The next picture to read, the earliest first. None if there is none before `limit`, or
    /// if that takes later pictures or answers that are not there yet.
    pub fn next(&mut self, frames: &[Frame], ended: bool, limit: usize) -> Option<usize> {
        if let Some(index) = self.between.pop_first() {
            return Some(index);
        }
        let next = match self.last {
            None => 0,
            Some(last) => self.after(last, frames, ended)?,
        };
        if next >= limit.min(frames.len()) {
            return None;
        }
        self.open.extend(self.last.map(|last| (last, next)));
        self.last = Some(next);
        Some(next)
    }
    /// The last picture that is near enough.
    fn after(&self, last: usize, frames: &[Frame], ended: bool) -> Option<usize> {
        let late = frames[last].time + self.apart;
        let rest = frames.get(last + 1..)?;
        let near = rest.iter().take(STEP).take_while(|f| f.time <= late);
        let near = near.count();
        // Maybe one more fits that is not there yet.
        let certain = ended || near == STEP || near < rest.len();
        certain.then_some(last + near.max(1))
    }
    /// Takes in what a picture says. `stays` tells whether the letters of two pictures, which
    /// say the same, are in those between them as well.
    pub fn tell(
        &mut self,
        index: usize,
        answer: Recognition,
        mut stays: impl FnMut(usize, usize) -> bool,
    ) {
        self.set(index, Rc::new(answer));
        let (mut settled, open) = std::mem::take(&mut self.open)
            .into_iter()
            .partition::<Vec<_>, _>(|&(a, b)| self.get(a).is_some() && self.get(b).is_some());
        self.open = open;
        while let Some((a, b)) = settled.pop() {
            if b - a < 2 {
                continue;
            }
            let (first, last) = (self.get(a).unwrap().clone(), self.get(b).unwrap());
            let written = !first.text.trim().is_empty() && !has_failed(&first.text);
            if written && first.text == last.text && stays(a, b) {
                (a + 1..b).for_each(|i| self.set(i, first.clone()));
            } else {
                let middle = (a + b) / 2;
                self.between.insert(middle);
                self.open.extend([(a, middle), (middle, b)]);
            }
        }
    }
    fn set(&mut self, index: usize, answer: Rc<Recognition>) {
        if self.known.len() <= index {
            self.known.resize(index + 1, None);
        }
        self.known[index] = Some(answer);
    }
    pub fn get(&self, index: usize) -> Option<&Rc<Recognition>> {
        self.known.get(index)?.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FAILED_TEXT;

    fn answer(text: &str) -> Recognition {
        Recognition {
            text: text.into(),
            elapsed_ms: 1.,
            confidence: None,
            model: "mock".into(),
            revision: "v1".into(),
            device: "cpu".into(),
        }
    }
    fn frames(times: impl Iterator<Item = f64>) -> Vec<Frame> {
        let frame = |time| Frame {
            time,
            path: "".into(),
        };
        times.map(frame).collect()
    }
    /// Reads pictures that say this, some at once and as they arrive. Returns what comes out of
    /// it and which ones were read.
    fn skim(
        says: &[&str],
        times: &[f64],
        skip: bool,
        at_once: usize,
        arriving: usize,
    ) -> (Vec<String>, Vec<usize>) {
        let all = frames(times.iter().copied());
        let mut skim = Skim::new(skip);
        let (mut there, mut read) = (arriving.min(all.len()), Vec::new());
        loop {
            let ended = there == all.len();
            let next = || skim.next(&all[..there], ended, usize::MAX);
            let batch: Vec<_> = std::iter::from_fn(next).take(at_once).collect();
            if batch.is_empty() && ended {
                break;
            }
            // The answers may come in any order.
            for &index in batch.iter().rev() {
                assert!(!read.contains(&index), "{index} twice");
                read.push(index);
                skim.tell(index, answer(says[index]), |a, b| {
                    assert_eq!(says[a], says[b]);
                    // A dot is a subtitle that is gone for a moment.
                    says[a..b].iter().all(|text| *text != ".")
                });
            }
            there = (there + arriving).min(all.len());
        }
        read.sort();
        let text = |i| skim.get(i).expect("every picture is settled").text.clone();
        ((0..all.len()).map(text).collect(), read)
    }
    fn at(fps: f64, count: usize) -> Vec<f64> {
        (0..count).map(|i| i as f64 / fps).collect()
    }
    #[test]
    fn pictures_between_two_that_say_the_same_are_not_read() {
        let says = ["一", "一", "一", "一", "一", "一", "一"];
        let (texts, read) = skim(&says, &at(3., 7), true, 1, 7);
        assert_eq!(
            (texts, read),
            (says.map(String::from).into(), vec![0, 3, 6])
        );
        let (_, read) = skim(&says, &at(3., 7), false, 1, 7);
        assert_eq!(read, [0, 1, 2, 3, 4, 5, 6]);
    }
    #[test]
    fn a_change_is_found_to_the_picture() {
        for change in 1..12 {
            let says: Vec<_> = (0..12)
                .map(|i| ["一", "二"][(i >= change) as usize])
                .collect();
            let (texts, read) = skim(&says, &at(3., 12), true, 4, 12);
            assert_eq!(texts, says);
            assert!(read.len() <= 7, "{read:?}");
        }
    }
    #[test]
    fn a_subtitle_that_was_gone_for_a_moment_is_not_skipped() {
        for gone in 1..8 {
            let mut says = ["一"; 9];
            says[gone] = ".";
            let (texts, read) = skim(&says, &at(3., 9), true, 2, 9);
            assert_eq!(texts, says);
            assert!(read.len() < 9);
        }
    }
    /// A caption or none in front of something, at a moment.
    fn look(caption: Option<u32>, moving: bool, moment: u32) -> Look {
        let picture = image::RgbImage::from_fn(960, 130, |x, y| {
            // Strokes of 6 px with an outline of 4.
            let near = |x: u32, y: u32| {
                let (column, row) = (x % 40, y % 40);
                let inside = (280..680).contains(&x) && (45..85).contains(&y);
                let stroke = |d: u32| (17 - d..23 + d).contains(&column);
                let bar = |d: u32| {
                    (10 * caption.unwrap_or(0) - d..10 * caption.unwrap_or(0) + 6 + d)
                        .contains(&row)
                };
                let d = |d| inside && (stroke(d) || bar(d));
                (caption.is_some() && d(0), caption.is_some() && d(4))
            };
            let shift = if moving { moment * 37 } else { 0 };
            let behind = ((x + shift) / 24 * 7919 + y / 24 * 104_729) % 251;
            // What compression does.
            let noise = (x * 31 + y * 17 + moment * 13) % 9;
            image::Rgb(match near(x, y) {
                (true, _) => [250 - noise as u8; 3],
                (_, true) => [20 + noise as u8; 3],
                _ => [(behind + noise).min(255) as u8; 3],
            })
        });
        Look::new(&picture.into())
    }
    #[test]
    fn letters_are_found_in_front_of_anything() {
        for moving in [false, true] {
            let there = [0, 1, 2, 3].map(|moment| look(Some(2), moving, moment));
            let stays =
                |between: &[&Look]| Look::stays(&there[0], &there[3], between.iter().copied());
            assert!(stays(&[&there[1], &there[2]]), "{moving}");
            let (none, other) = (look(None, moving, 1), look(Some(1), moving, 1));
            assert!(!stays(&[&none, &there[2]]), "{moving}");
            assert!(!stays(&[&there[1], &other]), "{moving}");
        }
        // Without anything that could be letters nobody can tell.
        let plain = || Look::new(&image::DynamicImage::new_rgb8(960, 130));
        assert!(!Look::stays(&plain(), &plain(), [&plain()].into_iter()));
        let small = Look::new(&image::DynamicImage::new_rgb8(3, 1));
        assert!(!Look::stays(&small, &plain(), [].into_iter()));
    }
    #[test]
    fn nothing_is_skipped_where_nothing_was_read() {
        // One picture with a subtitle, and the model failing on others.
        for said in ["", " ", FAILED_TEXT] {
            let mut says = [said; 10];
            says[4] = "一";
            let (texts, read) = skim(&says, &at(3., 10), true, 3, 10);
            assert_eq!((texts, read.len()), (says.map(String::from).into(), 10));
        }
    }
    #[test]
    fn it_makes_no_difference_how_pictures_arrive_and_are_read() {
        let mut says = Vec::new();
        for (text, count) in [
            ("", 2),
            ("一", 9),
            ("二", 1),
            ("三", 4),
            ("", 5),
            ("一", 13),
        ] {
            says.extend([text].repeat(count));
        }
        let expected = skim(&says, &at(3., says.len()), true, 1, says.len());
        assert_eq!(expected.0, says);
        assert!(expected.1.len() < says.len() * 3 / 4);
        for at_once in [1, 2, 8, 100] {
            for arriving in [1, 2, 7] {
                let times = at(3., says.len());
                assert_eq!(skim(&says, &times, true, at_once, arriving), expected);
            }
        }
    }
    #[test]
    fn far_apart_pictures_are_all_read() {
        let says = ["一"; 5];
        assert_eq!(skim(&says, &at(1., 5), true, 2, 1).1, [0, 1, 2, 3, 4]);
        // A still picture in the middle of the video.
        let times = [0., 0.33, 0.66, 9., 9.33];
        assert_eq!(skim(&says, &times, true, 2, 1).1, [0, 2, 3, 4]);
        // 3 a second out of 25, 30 and 24, where not every third of a second has a picture.
        for apart in [9. / 25., 11. / 30., 9. / 24.] {
            assert_eq!(skim(&says, &at(1. / apart, 5), true, 2, 1).1, [0, 3, 4]);
        }
        // However many there are, some are read.
        let read = skim(&["一"; 41], &at(60., 41), true, 2, 1).1;
        assert_eq!(read, [0, 10, 20, 30, 40]);
    }
}
