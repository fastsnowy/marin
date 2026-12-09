//! What the library window knows apart from its widgets: where it reads from, the recordings of
//! each source, what is loading and what failed. Scans and fetches run elsewhere; this decides
//! which to start and takes their results, dropping those a newer request replaced.

use std::path::PathBuf;

use marin_player_core::library::{RecordingEntry, RecordingSource, RecordingSourceFilter, filter_recordings};
use marin_player_core::state::Settings;
use marin_source::RecordedProgram;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Recordings,
    Captures,
}

impl Tab {
    pub fn index(self) -> usize {
        match self {
            Tab::Recordings => 0,
            Tab::Captures => 1,
        }
    }
}

/// The settings a scan depends on; a change re-scans only what it affects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sources {
    pub record_dir: PathBuf,
    pub capture_dir: PathBuf,
    pub epgstation: Option<String>,
    pub konomitv: Option<String>,
}

impl Sources {
    pub fn of(settings: &Settings) -> Self {
        Sources {
            record_dir: settings.resolved_record_dir(),
            capture_dir: settings.capture_dir.clone().unwrap_or_else(marin_capture::default_dir),
            epgstation: settings.effective_epgstation_url().map(str::to_owned),
            konomitv: settings.effective_konomitv_url().map(str::to_owned),
        }
    }

    fn url(&self, source: RecordingSource) -> Option<&str> {
        match source {
            RecordingSource::KonomiTv => self.konomitv.as_deref(),
            RecordingSource::EpgStation => self.epgstation.as_deref(),
            RecordingSource::Local => None,
        }
    }

    /// The sources `filter` lists with the servers set up now.
    pub fn listed(&self, filter: RecordingSourceFilter) -> Vec<RecordingSource> {
        filter.sources(self.konomitv.is_some(), self.epgstation.is_some())
    }

    pub fn has_server(&self) -> bool {
        self.konomitv.is_some() || self.epgstation.is_some()
    }

    pub fn available(&self, filter: RecordingSourceFilter) -> bool {
        filter.available(self.konomitv.is_some(), self.epgstation.is_some())
    }
}

/// Work the window should start. Each carries the generation its result must come back with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    ScanLocal(u64, PathBuf),
    ScanCaptures(u64, PathBuf),
    Fetch(RecordingSource, u64),
}

/// One server's recordings, asked for the first time a filter lists them.
#[derive(Default)]
struct Remote {
    entries: Vec<RecordingEntry>,
    /// Asked for since the server's URL last changed or 更新 was pressed.
    requested: bool,
    loading: bool,
    error: Option<String>,
    generation: u64,
}

pub struct Model {
    pub sources: Sources,
    pub filter: RecordingSourceFilter,
    local: Vec<RecordingEntry>,
    konomitv: Remote,
    epgstation: Remote,
    local_loading: bool,
    captures_loading: bool,
    local_generation: u64,
    captures_generation: u64,
    generations: u64,
}

impl Model {
    pub fn new(sources: Sources) -> Self {
        Model {
            sources,
            filter: RecordingSourceFilter::default(),
            local: Vec::new(),
            konomitv: Remote::default(),
            epgstation: Remote::default(),
            local_loading: false,
            captures_loading: false,
            local_generation: 0,
            captures_generation: 0,
            generations: 0,
        }
    }

    /// Everything to load when the window opens.
    pub fn start(&mut self) -> Vec<Job> {
        let mut jobs = vec![self.scan_local(), self.scan_captures()];
        jobs.extend(self.fetch_listed());
        jobs
    }

    fn next_generation(&mut self) -> u64 {
        self.generations += 1;
        self.generations
    }

    fn scan_local(&mut self) -> Job {
        self.local_loading = true;
        self.local_generation = self.next_generation();
        Job::ScanLocal(self.local_generation, self.sources.record_dir.clone())
    }

    fn scan_captures(&mut self) -> Job {
        self.captures_loading = true;
        self.captures_generation = self.next_generation();
        Job::ScanCaptures(self.captures_generation, self.sources.capture_dir.clone())
    }

    fn remote_mut(&mut self, source: RecordingSource) -> Option<&mut Remote> {
        match source {
            RecordingSource::KonomiTv => Some(&mut self.konomitv),
            RecordingSource::EpgStation => Some(&mut self.epgstation),
            RecordingSource::Local => None,
        }
    }

    fn remote(&self, source: RecordingSource) -> Option<&Remote> {
        match source {
            RecordingSource::KonomiTv => Some(&self.konomitv),
            RecordingSource::EpgStation => Some(&self.epgstation),
            RecordingSource::Local => None,
        }
    }

    /// Asks each server the filter lists for its recordings, unless it was already asked.
    fn fetch_listed(&mut self) -> Vec<Job> {
        let mut jobs = Vec::new();
        for source in self.sources.listed(self.filter) {
            if self.remote(source).is_some_and(|r| !r.requested) {
                let generation = self.next_generation();
                let remote = self.remote_mut(source).expect("a server");
                *remote = Remote { entries: std::mem::take(&mut remote.entries), requested: true, loading: true, error: None, generation };
                jobs.push(Job::Fetch(source, generation));
            }
        }
        jobs
    }

    /// The settings changed: re-scans what reads from what changed.
    pub fn set_sources(&mut self, next: Sources) -> Vec<Job> {
        let prev = std::mem::replace(&mut self.sources, next);
        let mut jobs = Vec::new();
        if prev.record_dir != self.sources.record_dir {
            jobs.push(self.scan_local());
        }
        let mut remotes_changed = false;
        for source in [RecordingSource::KonomiTv, RecordingSource::EpgStation] {
            if prev.url(source) != self.sources.url(source) {
                *self.remote_mut(source).expect("a server") = Remote::default();
                remotes_changed = true;
            }
        }
        if remotes_changed {
            if !self.sources.available(self.filter) {
                self.filter = RecordingSourceFilter::Auto;
            }
            jobs.extend(self.fetch_listed());
        }
        if prev.capture_dir != self.sources.capture_dir {
            jobs.push(self.scan_captures());
        }
        jobs
    }

    pub fn set_filter(&mut self, filter: RecordingSourceFilter) -> Vec<Job> {
        if self.filter == filter || !self.sources.available(filter) {
            return Vec::new();
        }
        self.filter = filter;
        self.fetch_listed()
    }

    /// 更新: loads the tab's lists again.
    pub fn refresh(&mut self, tab: Tab) -> Vec<Job> {
        match tab {
            Tab::Recordings => {
                self.konomitv.requested = false;
                self.epgstation.requested = false;
                let mut jobs = vec![self.scan_local()];
                jobs.extend(self.fetch_listed());
                jobs
            }
            Tab::Captures => vec![self.scan_captures()],
        }
    }

    /// A local scan finished; false when a newer one replaced it.
    pub fn local_scanned(&mut self, generation: u64, found: Vec<RecordingEntry>) -> bool {
        if generation != self.local_generation {
            return false;
        }
        self.local = found;
        self.local_loading = false;
        true
    }

    /// A capture scan finished; false when a newer one replaced it.
    pub fn captures_scanned(&mut self, generation: u64) -> bool {
        if generation != self.captures_generation {
            return false;
        }
        self.captures_loading = false;
        true
    }

    /// A server answered; false when a newer request replaced this one.
    pub fn fetched(&mut self, source: RecordingSource, generation: u64, result: Result<Vec<RecordedProgram>, String>) -> bool {
        let Some(remote) = self.remote_mut(source) else { return false };
        if remote.generation != generation || !remote.loading {
            return false;
        }
        remote.loading = false;
        match result {
            Ok(programs) => remote.entries = programs.into_iter().map(RecordingEntry::from_recorded).collect(),
            Err(error) => {
                remote.entries.clear();
                remote.error = Some(error);
            }
        }
        true
    }

    /// The entries the filter lists: local, then KonomiTV, then EPGStation.
    pub fn recordings(&self) -> Vec<RecordingEntry> {
        filter_recordings(&self.sources.listed(self.filter), &[&self.local, &self.konomitv.entries, &self.epgstation.entries])
    }

    pub fn loading(&self, tab: Tab) -> bool {
        match tab {
            Tab::Recordings => self.local_loading || self.listed_remotes().any(|r| r.loading),
            Tab::Captures => self.captures_loading,
        }
    }

    fn listed_remotes(&self) -> impl Iterator<Item = &Remote> {
        self.sources.listed(self.filter).into_iter().filter_map(|s| self.remote(s))
    }

    /// The errors of the servers listed, joined.
    pub fn errors(&self) -> Option<String> {
        let errors: Vec<&str> = self.listed_remotes().filter_map(|r| r.error.as_deref()).collect();
        (!errors.is_empty()).then(|| errors.join(" / "))
    }
}

/// The library's status line: loading, a note, or the servers' errors on the 録画 tab.
pub fn status(loading: bool, note: Option<&str>, tab: Tab, errors: Option<&str>) -> Option<(String, bool)> {
    if loading {
        return Some(("読み込み中…".into(), false));
    }
    if let Some(note) = note {
        return Some((note.to_owned(), true));
    }
    errors.filter(|_| tab == Tab::Recordings).map(|e| (e.to_owned(), true))
}

#[cfg(test)]
mod tests {
    use marin_source::RecorderKind;

    use super::*;

    fn sources(konomitv: Option<&str>) -> Sources {
        Sources { record_dir: "/rec".into(), capture_dir: "/cap".into(), epgstation: None, konomitv: konomitv.map(str::to_owned) }
    }

    fn program(title: &str) -> RecordedProgram {
        RecordedProgram {
            id: title.into(),
            title: title.into(),
            series_title: String::new(),
            episode: None,
            description: None,
            extended: None,
            channel_name: None,
            start_at: 0,
            duration_ms: 0,
            size_bytes: None,
            stream_url: "http://k/stream".into(),
            is_mpeg_ts: true,
            thumbnail_url: None,
            chapters: Vec::new(),
            backend: RecorderKind::KonomiTv,
        }
    }

    #[test]
    fn opening_scans_both_folders_and_asks_the_listed_server_once() {
        let mut model = Model::new(sources(Some("http://k")));
        let jobs = model.start();
        assert!(matches!(jobs[..], [Job::ScanLocal(_, _), Job::ScanCaptures(_, _), Job::Fetch(RecordingSource::KonomiTv, _)]));
        assert!(model.loading(Tab::Recordings) && model.loading(Tab::Captures));
        assert_eq!(model.set_filter(RecordingSourceFilter::Local), vec![]);
        assert_eq!(model.set_filter(RecordingSourceFilter::Auto), vec![], "already asked");
        assert_eq!(model.set_filter(RecordingSourceFilter::EpgStation), vec![], "not set up");
    }

    #[test]
    fn a_stale_result_is_dropped() {
        let mut model = Model::new(sources(None));
        let Job::ScanLocal(first, _) = model.start().remove(0) else { panic!() };
        let jobs = model.refresh(Tab::Recordings);
        let Job::ScanLocal(second, _) = jobs[0] else { panic!() };
        assert!(!model.local_scanned(first, Vec::new()));
        assert!(model.loading(Tab::Recordings));
        assert!(model.local_scanned(second, Vec::new()));
        assert!(!model.loading(Tab::Recordings));
    }

    #[test]
    fn remote_recordings_join_the_list_and_errors_show_on_the_recordings_tab() {
        let mut model = Model::new(sources(Some("http://k")));
        let jobs = model.start();
        let Job::Fetch(_, generation) = jobs[2] else { panic!() };
        assert!(model.fetched(RecordingSource::KonomiTv, generation, Ok(vec![program("#1"), program("#2")])));
        assert_eq!(model.recordings().iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["#1", "#2"]);
        model.set_filter(RecordingSourceFilter::Local);
        assert!(model.recordings().is_empty());

        model.set_filter(RecordingSourceFilter::Auto);
        let jobs = model.refresh(Tab::Recordings);
        let Some(Job::Fetch(_, generation)) = jobs.get(1).cloned() else { panic!("{jobs:?}") };
        assert!(model.fetched(RecordingSource::KonomiTv, generation, Err("KonomiTV に接続できません".into())));
        let errors = model.errors();
        assert_eq!(errors.as_deref(), Some("KonomiTV に接続できません"));
        assert_eq!(status(false, None, Tab::Recordings, errors.as_deref()), Some(("KonomiTV に接続できません".into(), true)));
        assert_eq!(status(false, None, Tab::Captures, errors.as_deref()), None);
        assert_eq!(status(true, Some("x"), Tab::Captures, None), Some(("読み込み中…".into(), false)));
    }

    #[test]
    fn a_changed_setting_rescans_only_what_it_affects() {
        let mut model = Model::new(sources(Some("http://k")));
        model.start();
        model.set_filter(RecordingSourceFilter::KonomiTv);
        assert_eq!(model.set_sources(sources(Some("http://k"))), vec![]);

        let jobs = model.set_sources(sources(None));
        assert_eq!(model.filter, RecordingSourceFilter::Auto, "the server's own filter goes with it");
        assert!(jobs.is_empty(), "{jobs:?}");

        let mut moved = sources(None);
        moved.capture_dir = "/elsewhere".into();
        assert!(matches!(model.set_sources(moved).as_slice(), [Job::ScanCaptures(_, dir)] if dir.as_os_str() == "/elsewhere"));
    }
}
