//! Non-blocking background poller for UI extension plugins (overlays and panels), and the queue
//! of panel actions: inputs, clickable items, buttons and links.
//!
//! Calls into JS plugins run on a worker thread at most once per second (and only when at least
//! one overlay or panel extension is enabled in `PipelineConfig`), so the caller's thread never
//! blocks. A panel action runs on its own worker thread and forces a re-poll when it ends, so the
//! panel shows its effect at once.

use std::collections::HashMap;
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use marin_plugin_host::types::{OverlayItem, PanelView, PlayerContext};
use marin_plugin_host::{Host, PipelineConfig, StepRef};

/// Minimum interval between background plugin render polls (1 Hz).
const POLL_INTERVAL: Duration = Duration::from_secs(1);

struct PollOutput {
    overlays: Vec<OverlayItem>,
    panels: Vec<(StepRef, PanelView)>,
    errors: Vec<String>,
}

/// A button press, input submit or item click waiting to reach the panel's `onAction`.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionRequest {
    pub step: StepRef,
    pub action_id: String,
    pub payload: Option<serde_json::Value>,
}

pub type ActionQueue = Arc<Mutex<Vec<ActionRequest>>>;
/// How a panel action ended; the error names the panel.
type ActionResult = Result<(), String>;

pub fn push_action(queue: &ActionQueue, request: ActionRequest) {
    queue.lock().unwrap_or_else(PoisonError::into_inner).push(request);
}

/// The payload an input's submit sends: which input, and its text.
pub fn input_payload(input_id: &str, value: &str) -> serde_json::Value {
    serde_json::json!({ "id": input_id, "value": value })
}

/// A panel input: the panel's step and the input's id.
pub type InputKey = (StepRef, String);

/// Manages background polling and cached render output for overlay and panel plugins, and the
/// per-input state `F` a front end keeps for each panel input.
pub struct UiPlugins<F = ()> {
    overlays: Vec<OverlayItem>,
    panels: Vec<(StepRef, PanelView)>,
    last_poll: Option<Instant>,
    last_settings_gen: u64,
    last_overlay_steps: Vec<StepRef>,
    last_panel_steps: Vec<StepRef>,
    in_flight: Option<mpsc::Receiver<PollOutput>>,
    /// Poll on the next frame regardless of the interval: a panel action just finished.
    force_poll: bool,
    /// Filled by click handlers, emptied by `poll`.
    actions: ActionQueue,
    actions_done: (mpsc::Sender<ActionResult>, mpsc::Receiver<ActionResult>),
    /// The last panel action's failure, shown under the panels until the next action.
    action_error: Option<String>,
    /// Panel text inputs, kept across re-renders so typed text survives the 1 Hz re-poll.
    inputs: HashMap<InputKey, F>,
}

impl<F> Default for UiPlugins<F> {
    fn default() -> Self {
        Self::new()
    }
}

impl<F> UiPlugins<F> {
    pub fn new() -> Self {
        Self {
            overlays: Vec::new(),
            panels: Vec::new(),
            last_poll: None,
            last_settings_gen: 0,
            last_overlay_steps: Vec::new(),
            last_panel_steps: Vec::new(),
            in_flight: None,
            force_poll: false,
            actions: ActionQueue::default(),
            actions_done: mpsc::channel(),
            action_error: None,
            inputs: HashMap::new(),
        }
    }

    fn has_queued_actions(&self) -> bool {
        !self.actions.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
    }

    /// Whether the next `poll` will call plugins and so needs the real player context. Building
    /// the context every frame for nothing is avoided this way.
    pub fn wants_context(&self, config: &PipelineConfig, settings_gen: u64) -> bool {
        if config.overlays.is_empty() && config.panels.is_empty() {
            return false;
        }
        self.has_queued_actions() || (self.in_flight.is_none() && (self.force_poll || self.config_changed(config, settings_gen) || self.last_poll.is_none_or(|last| last.elapsed() >= POLL_INTERVAL)))
    }

    fn config_changed(&self, config: &PipelineConfig, settings_gen: u64) -> bool {
        settings_gen != self.last_settings_gen || config.overlays != self.last_overlay_steps || config.panels != self.last_panel_steps
    }

    /// Runs queued panel actions on worker threads, each followed by an immediate re-poll.
    fn dispatch_actions(&mut self, host: Option<&Arc<Host>>, ctx: &PlayerContext) {
        let queued = std::mem::take(&mut *self.actions.lock().unwrap_or_else(PoisonError::into_inner));
        let Some(host) = host else { return };
        for request in queued {
            self.action_error = None;
            let (host, ctx, done) = (host.clone(), ctx.clone(), self.actions_done.0.clone());
            let spawned = std::thread::Builder::new().name("marin-panel-action".into()).spawn(move || {
                let result = host.invoke_panel_action(&request.step, &request.action_id, request.payload, &ctx).map_err(|e| format!("{}: {e}", request.step));
                let _ = done.send(result);
            });
            if let Err(e) = spawned {
                self.action_error = Some(e.to_string());
            }
        }
    }

    /// Collects any completed background poll and, when enabled and due (at most 1 Hz, or
    /// immediately when enabled steps or plugin settings changed or a panel action finished),
    /// dispatches a new non-blocking poll on a worker thread. Queued panel actions run here too.
    ///
    /// Returns `true` if the cached overlay or panel state changed.
    pub fn poll(&mut self, host: Option<&Arc<Host>>, config: &PipelineConfig, ctx: &PlayerContext, settings_gen: u64) -> bool {
        let mut changed = false;

        while let Ok(result) = self.actions_done.1.try_recv() {
            self.force_poll = true;
            if let Err(e) = result {
                eprintln!("marin: panel action {e}");
                self.action_error = Some(e);
                changed = true;
            }
        }

        if let Some(rx) = &self.in_flight {
            match rx.try_recv() {
                Ok(out) => {
                    for err in out.errors {
                        eprintln!("marin: ui-plugin: {err}");
                    }
                    if self.overlays != out.overlays || self.panels != out.panels {
                        self.overlays = out.overlays;
                        self.panels = out.panels;
                        changed = true;
                    }
                    self.in_flight = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.in_flight = None;
                }
            }
        }

        if config.overlays.is_empty() && config.panels.is_empty() {
            if !self.overlays.is_empty() || !self.panels.is_empty() {
                self.overlays.clear();
                self.panels.clear();
                changed = true;
            }
            self.last_overlay_steps.clear();
            self.last_panel_steps.clear();
            self.inputs.clear();
            self.actions.lock().unwrap_or_else(PoisonError::into_inner).clear();
            return changed;
        }

        if self.has_queued_actions() {
            self.dispatch_actions(host, ctx);
        }

        if self.in_flight.is_some() {
            return changed;
        }

        if !self.force_poll && !self.config_changed(config, settings_gen) && self.last_poll.is_some_and(|last| last.elapsed() < POLL_INTERVAL) {
            return changed;
        }

        let Some(host) = host.cloned() else {
            return changed;
        };

        self.force_poll = false;
        self.last_settings_gen = settings_gen;
        self.last_overlay_steps = config.overlays.clone();
        self.last_panel_steps = config.panels.clone();
        let overlay_steps = config.overlays.clone();
        let panel_steps = config.panels.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.last_poll = Some(Instant::now());

        let spawned = std::thread::Builder::new().name("marin-ui-plugins".into()).spawn(move || {
            let mut errors = Vec::new();
            let overlays = if overlay_steps.is_empty() {
                Vec::new()
            } else {
                let (items, failures) = host.render_overlays(&overlay_steps, &ctx);
                errors.extend(failures.into_iter().map(|f| f.to_string()));
                items
            };
            let panels = if panel_steps.is_empty() {
                Vec::new()
            } else {
                let (views, failures) = host.render_panels(&panel_steps, &ctx);
                errors.extend(failures.into_iter().map(|f| f.to_string()));
                views
            };
            let _ = tx.send(PollOutput { overlays, panels, errors });
        });

        if spawned.is_ok() {
            self.in_flight = Some(rx);
        }

        changed
    }

    pub fn has_overlays(&self) -> bool {
        !self.overlays.is_empty()
    }

    pub fn has_panels(&self) -> bool {
        !self.panels.is_empty()
    }

    pub fn overlays(&self) -> &[OverlayItem] {
        &self.overlays
    }

    pub fn panels(&self) -> &[(StepRef, PanelView)] {
        &self.panels
    }

    /// The state for one panel input, created by `init` the first time the input appears and kept
    /// while it stays, so what the user typed survives re-renders.
    pub fn input_or_insert_with(&mut self, step: &StepRef, input_id: &str, init: impl FnOnce() -> F) -> &F {
        self.inputs.entry((step.clone(), input_id.to_owned())).or_insert_with(init)
    }

    /// Drops the state of inputs that no cached panel shows any more.
    pub fn retain_live_inputs(&mut self) {
        let live: Vec<InputKey> = self.panels.iter().flat_map(|(step, view)| view.inputs.iter().map(move |i| (step.clone(), i.id.clone()))).collect();
        self.inputs.retain(|key, _| live.contains(key));
    }

    /// Where click handlers queue panel actions for the next `poll`.
    pub fn action_queue(&self) -> &ActionQueue {
        &self.actions
    }

    /// The last panel action's failure, shown under the panels until the next action.
    pub fn action_error(&self) -> Option<&str> {
        self.action_error.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use marin_plugin_host::types::Corner;

    use super::*;

    #[test]
    fn empty_config_never_polls_and_clears_cached_items() {
        let mut ui: UiPlugins = UiPlugins::new();
        ui.overlays.push(OverlayItem { corner: Corner::TopRight, text: "test".into(), subtext: None, accent_rgba: None });
        let config = PipelineConfig::default();
        let ctx = PlayerContext::default();
        assert!(!ui.wants_context(&config, 0));
        assert!(ui.poll(None, &config, &ctx, 0));
        assert!(!ui.has_overlays());
        assert!(!ui.has_panels());
        assert!(ui.in_flight.is_none());
        assert!(!ui.poll(None, &config, &ctx, 0));
    }

    #[test]
    fn poll_without_host_is_non_blocking_noop() {
        let mut ui: UiPlugins = UiPlugins::new();
        let config = PipelineConfig { overlays: vec!["dev.marin.program-hud/hud".parse().unwrap()], ..PipelineConfig::default() };
        assert!(ui.wants_context(&config, 0));
        assert!(!ui.poll(None, &config, &PlayerContext::default(), 0));
        assert!(ui.in_flight.is_none());
    }

    #[test]
    fn queued_actions_without_a_host_are_dropped() {
        let mut ui: UiPlugins = UiPlugins::new();
        let step: StepRef = "a/panel".parse().unwrap();
        let config = PipelineConfig { panels: vec![step.clone()], ..PipelineConfig::default() };
        push_action(&ui.actions, ActionRequest { step, action_id: "go".into(), payload: None });
        assert!(ui.wants_context(&config, 0));
        ui.poll(None, &config, &PlayerContext::default(), 0);
        assert!(!ui.has_queued_actions());
    }

    #[test]
    fn a_finished_action_forces_the_next_poll() {
        let mut ui: UiPlugins = UiPlugins::new();
        let config = PipelineConfig { panels: vec!["a/panel".parse().unwrap()], ..PipelineConfig::default() };
        ui.last_poll = Some(Instant::now());
        ui.last_panel_steps = config.panels.clone();
        assert!(!ui.wants_context(&config, 0));
        ui.actions_done.0.send(Err("a/panel: failed".into())).unwrap();
        assert!(ui.poll(None, &config, &PlayerContext::default(), 0));
        assert!(ui.force_poll);
        assert_eq!(ui.action_error.as_deref(), Some("a/panel: failed"));
        assert!(ui.wants_context(&config, 0));
    }

    #[test]
    fn input_payload_names_the_input_and_its_text() {
        assert_eq!(input_payload("q", "灯台"), serde_json::json!({ "id": "q", "value": "灯台" }));
    }

    #[test]
    fn input_state_is_kept_while_its_panel_shows_the_input() {
        use marin_plugin_host::types::PanelInput;
        let mut ui: UiPlugins<String> = UiPlugins::new();
        let step: StepRef = "a/panel".parse().unwrap();
        let input = |id: &str| PanelInput { id: id.into(), label: None, placeholder: None, initial_value: None, submit_label: None, action_id: String::new() };
        let mut view: PanelView = serde_json::from_value(serde_json::json!({ "title": "p" })).unwrap();
        view.inputs = vec![input("q")];
        ui.panels.push((step.clone(), view));
        assert_eq!(ui.input_or_insert_with(&step, "q", || "typed".into()), "typed");
        assert_eq!(ui.input_or_insert_with(&step, "q", || "new".into()), "typed");
        ui.input_or_insert_with(&step, "gone", || "x".into());
        ui.retain_live_inputs();
        assert_eq!(ui.input_or_insert_with(&step, "gone", || "fresh".into()), "fresh");
        assert_eq!(ui.input_or_insert_with(&step, "q", || "new".into()), "typed");
    }
}
