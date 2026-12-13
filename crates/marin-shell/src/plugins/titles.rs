//! Title normalizers (`Marin.provideTitleNormalizer`) applied to the library's entries.

use std::collections::{BTreeSet, HashMap};

use marin_player_core::library::{CaptureEntry, RecordingEntry};
use marin_plugins::api::TitleParts;
use marin_source::RecordedProgram;

use super::{CALL_TIMEOUT, Host, host};

impl Host {
    /// What the running title normalizers read from each of `titles`: for each title, the first
    /// plugin that answers with a series or an episode. Blocks: call it off the core and UI
    /// threads.
    pub fn read_titles(&self, titles: &[String]) -> HashMap<String, TitleParts> {
        let normalizers: Vec<_> = self.running().into_iter().filter(|p| p.provides().titles).collect();
        let mut found = HashMap::new();
        for plugin in normalizers {
            let left: Vec<String> = titles.iter().filter(|t| !found.contains_key(*t)).cloned().collect();
            if left.is_empty() {
                break;
            }
            match plugin.normalize_titles(left.clone(), CALL_TIMEOUT) {
                Ok(parts) => {
                    for (title, part) in left.into_iter().zip(parts) {
                        if let Some(part) = part.map(trimmed).filter(|p| p.series.is_some() || p.episode.is_some()) {
                            found.insert(title, part);
                        }
                    }
                }
                Err(e) => println!("plugins: titles {} failed: {e}", plugin.manifest.id),
            }
        }
        found
    }
}

fn trimmed(parts: TitleParts) -> TitleParts {
    let keep = |s: Option<String>| s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    TitleParts { series: keep(parts.series), episode: keep(parts.episode) }
}

/// The series the running title normalizers name for each of `titles` they read one from.
fn series_of(titles: impl Iterator<Item = String>) -> HashMap<String, String> {
    let Some(host) = host() else { return HashMap::new() };
    let unique: Vec<String> = titles.collect::<BTreeSet<_>>().into_iter().collect();
    if unique.is_empty() {
        return HashMap::new();
    }
    host.read_titles(&unique).into_iter().filter_map(|(title, parts)| Some((title, parts.series?))).collect()
}

/// Regroups recordings under the series title normalizers read from their titles.
pub fn apply_to_recordings(entries: &mut [RecordingEntry]) {
    let series = series_of(entries.iter().map(|e| e.title.clone()));
    for entry in entries {
        if let Some(s) = series.get(&entry.title) {
            entry.series_title = s.clone();
        }
    }
}

/// Regroups captures under the series title normalizers read from their programme titles.
pub fn apply_to_captures(entries: &mut [CaptureEntry]) {
    let series = series_of(entries.iter().filter_map(|e| e.meta.program.clone()));
    for entry in entries {
        if let Some(s) = entry.meta.program.as_ref().and_then(|p| series.get(p)) {
            entry.series_title = s.clone();
        }
    }
}

/// Gives recorders' programmes the series title normalizers read from their titles, over the
/// recorder's own series title.
pub fn apply_to_programs(programs: &mut [RecordedProgram]) {
    let series = series_of(programs.iter().map(|p| p.title.clone()));
    for program in programs {
        if let Some(s) = series.get(&program.title) {
            program.series_title = s.clone();
        }
    }
}
