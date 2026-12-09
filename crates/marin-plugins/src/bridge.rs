//! The channel between the player and one engine of a plugin.

use std::sync::{Arc, Mutex};

use nsh_core::JsonValue;
use tokio::sync::{mpsc, oneshot};

use crate::host_module::PlayerState;

/// What the player sends a plugin's engine.
pub(crate) enum ToPlugin {
    Event { name: String, data: JsonValue },
    Enrich { program: JsonValue, reply: oneshot::Sender<Result<JsonValue, String>> },
    Frame { data: Vec<u8>, width: u32, height: u32, reply: oneshot::Sender<Result<Vec<u8>, String>> },
}

/// What a plugin asks of the player.
#[derive(Debug, Clone, PartialEq)]
pub enum Outgoing {
    Notify { plugin: String, text: String, level: String },
    Command { plugin: String, id: String, label: String },
}

/// State every engine of a plugin reads.
#[derive(Default)]
pub struct Shared {
    pub player: Mutex<PlayerState>,
    pub program: Mutex<Option<JsonValue>>,
}

/// One engine's end: its inbox and the plugin's shared state.
pub struct Bridge {
    pub plugin_id: String,
    pub shared: Arc<Shared>,
    tx: mpsc::UnboundedSender<ToPlugin>,
    rx: Mutex<Option<mpsc::UnboundedReceiver<ToPlugin>>>,
    out: std::sync::mpsc::Sender<Outgoing>,
}

impl Bridge {
    pub(crate) fn new(plugin_id: String, shared: Arc<Shared>, out: std::sync::mpsc::Sender<Outgoing>) -> Arc<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        Arc::new(Bridge { plugin_id, shared, tx, rx: Mutex::new(Some(rx)), out })
    }

    pub(crate) fn take_inbox(&self) -> Option<mpsc::UnboundedReceiver<ToPlugin>> {
        self.rx.lock().unwrap().take()
    }

    pub(crate) fn send(&self, message: ToPlugin) -> bool {
        self.tx.send(message).is_ok()
    }

    pub(crate) fn send_out(&self, message: OutgoingKind) {
        let plugin = self.plugin_id.clone();
        let _ = self.out.send(match message {
            OutgoingKind::Notify { text, level } => Outgoing::Notify { plugin, text, level },
            OutgoingKind::Command { id, label } => Outgoing::Command { plugin, id, label },
        });
    }
}

pub(crate) enum OutgoingKind {
    Notify { text: String, level: String },
    Command { id: String, label: String },
}
