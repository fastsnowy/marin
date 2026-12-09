//! `@marin/host`: what a plugin's TSX imports to reach the player.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use nsh_core::JsonValue;
use nsh_core::element::{CallCx, Callback, JsObject, Stop, engine_context, module};

use crate::bridge::{Bridge, OutgoingKind, ToPlugin};

/// The engine's link to its plugin, given in its `EngineContext`.
#[derive(Clone)]
pub struct Bound(pub Arc<Bridge>);

static PENDING: Mutex<Option<HashMap<String, Arc<Bridge>>>> = Mutex::new(None);

/// Lets a view's engine bind itself to `bridge` with `token` (`Marin.attach`).
pub(crate) fn offer(token: String, bridge: Arc<Bridge>) {
    PENDING.lock().unwrap().get_or_insert_with(HashMap::new).insert(token, bridge);
}

type FrameProcessor = Callback<(Vec<u8>, f64, f64), Vec<u8>>;

#[derive(Default)]
struct Local {
    bridge: Option<Arc<Bridge>>,
    listeners: Vec<(u64, String, Callback<JsonValue>)>,
    next: u64,
    enricher: Option<Callback<JsonValue, JsonValue>>,
    processor: Option<FrameProcessor>,
    pumping: bool,
}

thread_local! {
    static LOCAL: RefCell<Local> = RefCell::new(Local::default());
}

fn bridge() -> Option<Arc<Bridge>> {
    engine_context::<Bound>().map(|b| b.0.clone()).or_else(|| LOCAL.with(|l| l.borrow().bridge.clone()))
}

fn start_pump(cx: &CallCx<'_>) {
    let Some(bridge) = bridge() else { return };
    if LOCAL.with(|l| std::mem::replace(&mut l.borrow_mut().pumping, true)) {
        return;
    }
    let Some(mut rx) = bridge.take_inbox() else { return };
    cx.start(async move {
        while let Some(message) = rx.recv().await {
            deliver(message).await;
        }
    });
}

async fn deliver(message: ToPlugin) {
    match message {
        ToPlugin::Event { name, data } => {
            let listeners: Vec<_> = LOCAL.with(|l| {
                l.borrow().listeners.iter().filter(|(_, n, _)| *n == name).map(|(_, _, c)| c.clone()).collect()
            });
            for listener in listeners {
                if let Err(e) = listener.call_async(data.clone()).await {
                    log::warn!("listener of {name}: {e}");
                }
            }
        }
        ToPlugin::Enrich { program, reply } => {
            let enricher = LOCAL.with(|l| l.borrow().enricher.clone());
            let result = match enricher {
                Some(enricher) => enricher.call_async(program).await,
                None => Err("no enricher".into()),
            };
            let _ = reply.send(result);
        }
        ToPlugin::Frame { data, width, height, reply } => {
            let processor = LOCAL.with(|l| l.borrow().processor.clone());
            let result = match processor {
                Some(processor) => processor.call_async((data, width as f64, height as f64)).await,
                None => Err("no frame processor".into()),
            };
            let _ = reply.send(result);
        }
    }
}

/// What the player shows now.
#[derive(Debug, Clone, Default, PartialEq, JsObject, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerState {
    /// The service (channel) name, empty when nothing is tuned.
    pub service: String,
    /// The title of the programme on air.
    pub title: String,
    /// Whether playback is paused.
    pub paused: bool,
    /// The playback position in milliseconds.
    pub position_ms: f64,
    /// Whether a recording is running.
    pub recording: bool,
}

/// The player: its state, notifications, commands and events.
#[module]
pub struct Marin;

#[module]
impl Marin {
    /// Binds this view to its plugin with the token the host passed in `host.params.marin`.
    pub fn attach(token: String) -> bool {
        let found = PENDING.lock().unwrap().as_mut().and_then(|m| m.remove(&token));
        let ok = found.is_some();
        LOCAL.with(|l| l.borrow_mut().bridge = found);
        ok
    }

    /// The plugin's id.
    pub fn id() -> String {
        bridge().map(|b| b.plugin_id.clone()).unwrap_or_default()
    }

    /// What the player shows now.
    pub fn player() -> PlayerState {
        bridge().map(|b| b.shared.player.lock().unwrap().clone()).unwrap_or_default()
    }

    /// The programme on air, as the guide has it; `null` when none is known.
    pub fn program() -> Option<JsonValue> {
        bridge().and_then(|b| b.shared.program.lock().unwrap().clone())
    }

    /// Shows `text` over the player; `level` is `"info"`, `"warn"` or `"error"`.
    pub fn notify(text: String, level: Option<String>) {
        if let Some(b) = bridge() {
            b.send_out(OutgoingKind::Notify { text, level: level.unwrap_or_else(|| "info".into()) });
        }
    }

    /// Adds a command the user can run from the palette or a shortcut; running it emits `command`
    /// with `{ id }`.
    pub fn register_command(id: String, label: String) {
        if let Some(b) = bridge() {
            b.send_out(OutgoingKind::Command { id, label });
        }
    }

    /// Calls `listener` with every `event` the player emits (`player`, `tune`, `command`,
    /// `recording`); returns a function that stops it.
    pub fn on(event: String, #[args(data)] listener: Callback<JsonValue>, cx: CallCx<'_>) -> Stop {
        let id = LOCAL.with(|l| {
            let mut l = l.borrow_mut();
            l.next += 1;
            let id = l.next;
            l.listeners.push((id, event, listener));
            id
        });
        start_pump(&cx);
        Stop::new(move || LOCAL.with(|l| l.borrow_mut().listeners.retain(|(i, _, _)| *i != id)))
    }

    /// Makes `enrich` the plugin's enricher: given a programme, it returns metadata to merge.
    pub fn provide_enricher(#[args(program)] enrich: Callback<JsonValue, JsonValue>, cx: CallCx<'_>) {
        LOCAL.with(|l| l.borrow_mut().enricher = Some(enrich));
        start_pump(&cx);
    }

    /// Makes `process` the plugin's frame processor: given a yuv420p frame (the Y, U and V planes in
    /// turn), its width and height, it returns the frame to show.
    pub fn provide_frame_processor(#[args(frame, width, height)] process: FrameProcessor, cx: CallCx<'_>) {
        LOCAL.with(|l| l.borrow_mut().processor = Some(process));
        start_pump(&cx);
    }
}
