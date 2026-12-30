//! Hands on the pictures of a video while FFmpeg still takes them out of it, so that the model
//! can start with the first ones.
use crate::{check, video::sample_into, Frame, RegionTrack, Settings, Video};
use anyhow::{anyhow, Result};
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, Ordering},
        Condvar, Mutex,
    },
    thread,
    time::Duration,
};

/// The pictures of a video, of which some may be still to come.
#[derive(Default)]
pub struct Feed {
    state: Mutex<State>,
    news: Condvar,
}
#[derive(Default)]
struct State {
    frames: Vec<Frame>,
    /// Set once there are no more, or once it is clear that they will not come.
    end: Option<Result<()>>,
}
impl Feed {
    /// Pictures that are all there.
    pub fn of(frames: &[Frame]) -> Self {
        let feed = Self::default();
        *feed.state.lock().unwrap() = State {
            frames: frames.to_vec(),
            end: Some(Ok(())),
        };
        feed
    }
    fn add(&self, frame: Frame) {
        self.state.lock().unwrap().frames.push(frame);
        self.news.notify_all();
    }
    fn end(&self, result: Result<()>) {
        self.state.lock().unwrap().end = Some(result);
        self.news.notify_all();
    }
    /// Adds the pictures that are not in `frames` yet, and tells whether those are all. With
    /// `wait` it only returns once there is something new.
    pub(crate) fn take(&self, frames: &mut Vec<Frame>, wait: bool, c: &AtomicBool) -> Result<bool> {
        let mut state = self.state.lock().unwrap();
        loop {
            check(c)?;
            if let Some(Err(e)) = &mut state.end {
                return Err(std::mem::replace(e, anyhow!("화면을 준비하지 못했습니다.")));
            }
            let new = state.frames.len() > frames.len();
            frames.extend_from_slice(&state.frames[frames.len()..]);
            let ended = state.end.is_some();
            if new || ended || !wait {
                return Ok(ended);
            }
            let pause = Duration::from_millis(50);
            state = self.news.wait_timeout(state, pause).unwrap().0;
        }
    }
    /// All pictures, once they are there.
    pub(crate) fn all(&self, c: &AtomicBool) -> Result<Vec<Frame>> {
        let mut frames = Vec::new();
        while !self.take(&mut frames, true, c)? {}
        Ok(frames)
    }
}
/// Picks the frames of a video like `sample_for`, and runs `read` with them at the same time.
/// Stops picking when `read` is done, which is early only if it failed.
pub fn while_sampling<T>(
    v: &Video,
    tracks: &[RegionTrack],
    s: &Settings,
    read: impl FnOnce(&Feed) -> Result<T>,
) -> Result<T> {
    let (feed, stop) = (Feed::default(), AtomicBool::new(false));
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut add = |frame| feed.add(frame);
            let sample = || sample_into(v, tracks, s, &stop, &mut add).map(drop);
            // Whoever waits for pictures must hear of it in any case.
            let result = catch_unwind(AssertUnwindSafe(sample));
            feed.end(result.unwrap_or_else(|_| Err(anyhow!("화면을 준비하던 작업이 멈췄습니다."))));
        });
        let result = read(&feed);
        stop.store(true, Ordering::Relaxed);
        result
    })
}
