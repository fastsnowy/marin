//! Non-blocking background runner for enricher plugins.
//!
//! Runs active enrichers off the caller's thread whenever the current programme, active enricher
//! list, loaded plugin host, or plugin settings generation changes, and reports whether work
//! title, episode number, and tags were resolved.

use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;

use marin_plugin_host::types::{Enrichment, ProgramInfo};
use marin_plugin_host::{Host, PipelineConfig, StepRef};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
    program: ProgramInfo,
    steps: Vec<StepRef>,
    host_ptr: usize,
    settings_gen: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnrichStatus {
    /// No enricher extensions are enabled in the pipeline.
    Disabled,
    /// Currently fetching / running enrichers on a background thread.
    Loading,
    /// Enrichers finished for the current programme.
    Ready {
        enrichment: Enrichment,
        failures: Vec<String>,
    },
}

struct PollResult {
    key: Key,
    enrichment: Enrichment,
    failures: Vec<String>,
}

pub struct EnrichTracker {
    status: EnrichStatus,
    last_key: Option<Key>,
    in_flight: Option<mpsc::Receiver<PollResult>>,
}

impl Default for EnrichTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl EnrichTracker {
    pub fn new() -> Self {
        Self {
            status: EnrichStatus::Disabled,
            last_key: None,
            in_flight: None,
        }
    }

    pub fn status(&self) -> &EnrichStatus {
        &self.status
    }

    /// Returns the resolved enrichment when ready.
    pub fn enrichment(&self) -> Option<&Enrichment> {
        match &self.status {
            EnrichStatus::Ready { enrichment, .. } => Some(enrichment),
            _ => None,
        }
    }

    /// Forces the next `poll` to re-run enrichers even if programme and settings haven't changed.
    pub fn invalidate(&mut self) {
        self.last_key = None;
        self.in_flight = None;
    }

    pub fn is_loading(&self) -> bool {
        self.in_flight.is_some()
    }

    /// Collects completed work and dispatches a new background enrichment when inputs change.
    /// Returns `true` when the displayed status changed.
    pub fn poll(
        &mut self,
        host: Option<&Arc<Host>>,
        steps: &[StepRef],
        program: &ProgramInfo,
        settings_gen: u64,
    ) -> bool {
        let mut changed = false;

        if let Some(rx) = &self.in_flight {
            match rx.try_recv() {
                Ok(res) => {
                    self.in_flight = None;
                    if self.last_key.as_ref() == Some(&res.key) {
                        self.status = EnrichStatus::Ready {
                            enrichment: res.enrichment,
                            failures: res.failures,
                        };
                        changed = true;
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.in_flight = None;
                }
            }
        }

        if steps.is_empty() {
            if self.status != EnrichStatus::Disabled || self.last_key.is_some() {
                self.status = EnrichStatus::Disabled;
                self.last_key = None;
                self.in_flight = None;
                changed = true;
            }
            return changed;
        }

        let Some(host) = host.cloned() else {
            return changed;
        };

        let key = Key {
            program: program.clone(),
            steps: steps.to_vec(),
            host_ptr: Arc::as_ptr(&host) as usize,
            settings_gen,
        };

        if self.last_key.as_ref() == Some(&key) {
            return changed;
        }

        self.last_key = Some(key.clone());
        self.status = EnrichStatus::Loading;
        changed = true;

        let (tx, rx) = mpsc::channel();
        let cfg = PipelineConfig {
            enrichers: steps.to_vec(),
            ..PipelineConfig::default()
        };
        let prog = program.clone();
        let spawned = std::thread::Builder::new()
            .name("marin-enricher".into())
            .spawn(move || {
                let (pipeline, resolve_errs) = host.pipeline(&cfg);
                let mut failures: Vec<String> = resolve_errs.into_iter().map(|e| e.to_string()).collect();
                let (enrichment, call_errs) = pipeline.enrich(&prog);
                failures.extend(call_errs.into_iter().map(|f| f.to_string()));
                let _ = tx.send(PollResult {
                    key,
                    enrichment,
                    failures,
                });
            });

        if spawned.is_ok() {
            self.in_flight = Some(rx);
        } else {
            self.status = EnrichStatus::Ready {
                enrichment: Enrichment::default(),
                failures: vec!["取得スレッドの起動に失敗しました".into()],
            };
        }

        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_steps_stays_disabled() {
        let mut tracker = EnrichTracker::new();
        let prog = ProgramInfo::default();
        assert!(!tracker.poll(None, &[], &prog, 0));
        assert_eq!(*tracker.status(), EnrichStatus::Disabled);
    }

    #[test]
    fn without_host_is_noop() {
        let mut tracker = EnrichTracker::new();
        let steps = vec!["dev.marin.syobocal-enricher/syobocal".parse().unwrap()];
        let prog = ProgramInfo {
            name: Some("テスト".into()),
            ..ProgramInfo::default()
        };
        assert!(!tracker.poll(None, &steps, &prog, 0));
        assert!(!tracker.is_loading());
    }
}
