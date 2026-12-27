//! What the guide window reads of the core: a copy of the guide, taken on the core thread while
//! the window is open and the guide's generation changes (at most once a second while events
//! keep changing it), the guide's state, the service playing and the settings.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use marin_guide::Guide;
use marin_player_core::player::{GuideState, PlayerCore};
use marin_player_core::state::Settings;
use marin_source::ServiceItemId;

use crate::present::LogoUris;

const COPY_EVERY: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    NotConnected,
    Loading,
    Ready,
    Failed(String),
}

/// One published state. `version` changes with every publish.
#[derive(Clone, Default)]
pub struct Published {
    pub version: u64,
    pub guide: Option<Arc<Guide>>,
    pub status: Status,
    pub service: Option<ServiceItemId>,
    pub settings: Arc<Settings>,
    pub logos: LogoUris,
}

impl PartialEq for Published {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version
    }
}

#[derive(Default)]
pub struct GuideFeed {
    version: AtomicU64,
    watched: AtomicBool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    published: Published,
    generation: Option<u64>,
    copied: Option<Instant>,
}

impl GuideFeed {
    /// Called by the core thread after every tick.
    pub fn publish<F: Send + 'static>(&self, core: &PlayerCore<F>, logos: &LogoUris) {
        let mut s = self.state.lock().unwrap();
        let live = core.live();
        let status = match live.map(|l| &l.guide_state) {
            None => Status::NotConnected,
            Some(GuideState::Loading) => Status::Loading,
            Some(GuideState::Ready) => Status::Ready,
            Some(GuideState::Failed(e)) => Status::Failed(e.clone()),
        };
        let service = live.map(|l| l.service.id);
        let watched = self.watched.load(Ordering::Acquire);
        if !watched {
            s.generation = None;
            s.published.guide = None;
        }
        let generation = live.map(|l| l.guide_generation);
        let copy_due = watched
            && generation != s.generation && (status != s.published.status || s.copied.is_none_or(|t| t.elapsed() >= COPY_EVERY));
        let settings_changed = *s.published.settings != *core.settings();
        let logos_changed = !Arc::ptr_eq(&s.published.logos, logos);
        if !copy_due && !settings_changed && !logos_changed && status == s.published.status && service == s.published.service {
            return;
        }
        let first = s.copied.is_none();
        let p = &mut s.published;
        if copy_due {
            let started = Instant::now();
            p.guide = live.map(|l| Arc::new(l.guide.clone()));
            if first {
                let programs = p.guide.as_ref().map_or(0, |g| g.services().iter().map(|sv| g.programs(sv.id).len()).sum::<usize>());
                println!("guide: feed copy {programs} programs in {:.2} ms", started.elapsed().as_secs_f64() * 1e3);
            }
        }
        if settings_changed {
            p.settings = Arc::new(core.settings().clone());
        }
        p.logos = logos.clone();
        p.status = status;
        p.service = service;
        p.version += 1;
        let version = p.version;
        if copy_due {
            s.generation = generation;
            s.copied = Some(Instant::now());
        }
        self.version.store(version, Ordering::Release);
    }

    /// The guide window opened (`true`) or closed: the guide is copied only while it is open.
    pub fn watch(&self, on: bool) {
        self.watched.store(on, Ordering::Release);
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    pub fn get(&self) -> Published {
        self.state.lock().unwrap().published.clone()
    }
}
