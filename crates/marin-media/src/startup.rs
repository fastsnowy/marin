//! One log line the first time each step of starting playback happens, in milliseconds since the
//! tune started, so the time to the first picture can be split into its steps.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Clone, Copy, Debug)]
pub enum Mark {
    ResponseHeaders,
    FirstBytes,
    /// `avformat_open_input` returned: the container is recognised and the PMT read.
    Opened,
    FirstVideoPacket,
    FirstKeyframe,
    FirstDecoded,
    FirstDeinterlaced,
    FirstAudio,
    /// The audio device called back for the first time.
    AudioDevice,
    /// The first audio callback that played queued samples, which starts the clock.
    ClockStarted,
    /// The UI took the first frame for display.
    FirstShown,
    /// The first frame the clock made due: from here pictures move.
    FirstDue,
}

const MARKS: usize = Mark::FirstDue as usize + 1;

impl Mark {
    fn name(self) -> &'static str {
        match self {
            Mark::ResponseHeaders => "response_headers",
            Mark::FirstBytes => "first_bytes",
            Mark::Opened => "opened",
            Mark::FirstVideoPacket => "first_video_packet",
            Mark::FirstKeyframe => "first_keyframe",
            Mark::FirstDecoded => "first_decoded",
            Mark::FirstDeinterlaced => "first_deinterlaced",
            Mark::FirstAudio => "first_audio",
            Mark::AudioDevice => "audio_device",
            Mark::ClockStarted => "clock_started",
            Mark::FirstShown => "first_shown",
            Mark::FirstDue => "first_due",
        }
    }
}

/// Shared by every thread of one tune. Cloning is cheap.
#[derive(Clone)]
pub struct Startup(Arc<Inner>);

struct Inner {
    origin: Instant,
    seen: [AtomicBool; MARKS],
}

impl Startup {
    pub fn new(origin: Instant) -> Self {
        Self(Arc::new(Inner { origin, seen: std::array::from_fn(|_| AtomicBool::new(false)) }))
    }

    pub fn mark(&self, mark: Mark) {
        self.mark_with(mark, format_args!(""));
    }

    /// Logs `mark` with `detail` appended, the first time only.
    pub fn mark_with(&self, mark: Mark, detail: fmt::Arguments) {
        if !self.0.seen[mark as usize].swap(true, Ordering::Relaxed) {
            println!("startup: {} {} ms {detail}", mark.name(), self.0.origin.elapsed().as_millis());
        }
    }
}
