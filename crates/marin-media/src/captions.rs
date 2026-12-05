//! Decoded captions waiting for the audio clock, one lane per caption stream and language, so a
//! language switch shows that language's current caption at once.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use marin_caption::Screen;
use marin_ts::Pid;

use crate::sync::Stamp;

/// Captions held per lane. A statement comes every few seconds, so this covers any read-ahead;
/// it only bounds a lane nobody asks for.
const LANE_CAP: usize = 32;

#[derive(Default)]
struct Lane {
    queue: VecDeque<(Stamp, Arc<Screen>)>,
    shown: Option<Arc<Screen>>,
}

#[derive(Default)]
pub(crate) struct CaptionQueue {
    lanes: Mutex<HashMap<(Pid, u8), Lane>>,
}

impl CaptionQueue {
    pub fn push(&self, pid: Pid, language: u8, at: Stamp, screen: Screen) {
        let mut lanes = self.lanes.lock().unwrap();
        let lane = lanes.entry((pid, language)).or_default();
        if lane.queue.len() == LANE_CAP {
            lane.queue.pop_front();
        }
        lane.queue.push_back((at, Arc::new(screen)));
    }

    /// Moves every lane up to `clock` and returns the screen lane `(pid, language)` shows. A
    /// caption of an epoch the clock has left is shown late rather than lost; one of a later
    /// epoch waits.
    pub fn at(&self, clock: Stamp, pid: Pid, language: u8) -> Option<Arc<Screen>> {
        let mut lanes = self.lanes.lock().unwrap();
        for lane in lanes.values_mut() {
            while lane.queue.front().is_some_and(|(at, _)| at.epoch < clock.epoch || (at.epoch == clock.epoch && clock.pts.since(at.pts) >= 0)) {
                lane.shown = lane.queue.pop_front().map(|(_, s)| s);
            }
        }
        lanes.get(&(pid, language)).and_then(|l| l.shown.clone()).filter(|s| !s.runs.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use marin_caption::{Rgba, Run, Size};
    use marin_core::Pts90k;

    fn at(epoch: u32, pts: u64) -> Stamp {
        Stamp { epoch, pts: Pts90k::new(pts) }
    }

    fn screen(text: &str) -> Screen {
        let size = Size { width: 36, height: 36 };
        let white = Rgba { r: 255, g: 255, b: 255, a: 255 };
        let glyphs = text.chars().map(marin_caption::Glyph::Char).collect();
        Screen { plane: Size { width: 960, height: 540 }, runs: vec![Run { x: 0, y: 0, cell: size, glyph: size, fg: white, bg: white, glyphs }] }
    }

    #[test]
    fn each_lane_shows_its_latest_due_caption_until_cleared() {
        let q = CaptionQueue::default();
        let (pid, jpn, eng) = (Pid::new(0x130), 0, 1);
        q.push(pid, jpn, at(0, 1000), screen("字幕"));
        q.push(pid, eng, at(0, 1000), screen("cap"));
        q.push(pid, jpn, at(0, 5000), Screen::default());
        assert_eq!(q.at(at(0, 999), pid, jpn), None);
        assert_eq!(q.at(at(0, 1000), pid, jpn).unwrap().text(), "字幕");
        assert_eq!(q.at(at(0, 4000), pid, eng).unwrap().text(), "cap");
        assert_eq!(q.at(at(0, 5000), pid, jpn), None);
        assert_eq!(q.at(at(0, 5000), pid, eng).unwrap().text(), "cap");
    }

    #[test]
    fn a_later_epoch_waits_for_the_clock_to_cross() {
        let q = CaptionQueue::default();
        let pid = Pid::new(0x130);
        q.push(pid, 0, at(0, 900_000), screen("a"));
        q.push(pid, 0, at(1, 100), screen("b"));
        assert_eq!(q.at(at(0, 900_000), pid, 0).unwrap().text(), "a");
        assert_eq!(q.at(at(0, 950_000), pid, 0).unwrap().text(), "a");
        assert_eq!(q.at(at(1, 100), pid, 0).unwrap().text(), "b");
    }
}
