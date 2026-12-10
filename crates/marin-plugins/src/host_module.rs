//! `@marin/host`: what a plugin's TSX imports to reach the player.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use nsh_core::JsonValue;
use nsh_core::element::{CallCx, Callback, Stop, engine_context, module};

use crate::api::{
    CaptureActionSpec, CaptureImage, Chapter, CommandSpec, Enrichment, FilterSpec, MaybeAsync, MediaInfo, NotifyLevel, PlayerState, Program, Region,
    SettingValues, Settles, SinkFile,
};
use crate::bridge::{Bridge, Outgoing, ToPlugin};

/// The engine's link to its plugin, given in its `EngineContext`.
#[cfg_attr(not(feature = "runtime"), allow(dead_code))]
#[derive(Clone)]
pub struct Bound(pub Arc<Bridge>);

static VIEWS: Mutex<Option<HashMap<String, Arc<Bridge>>>> = Mutex::new(None);

#[cfg(feature = "runtime")]
pub(crate) fn offer(token: String, bridge: Arc<Bridge>) {
    VIEWS.lock().unwrap().get_or_insert_with(HashMap::new).insert(token, bridge);
}

#[cfg(feature = "runtime")]
pub(crate) fn withdraw(token: &str) {
    if let Some(map) = VIEWS.lock().unwrap().as_mut() {
        map.remove(token);
    }
}

/// The most pixels a JS region processor gets per frame.
pub const MAX_REGION_PIXELS: u32 = 512 * 512;
/// The longest notification text, in characters.
pub const MAX_NOTIFY_CHARS: usize = 512;

type RegionProcessor = Callback<(Vec<u8>, u32, u32), Vec<u8>>;

#[derive(Default)]
struct Local {
    bridge: Option<Arc<Bridge>>,
    listeners: Vec<(u64, String, Callback<JsonValue>)>,
    next: u64,
    commands: HashMap<String, Callback>,
    capture_actions: HashMap<String, Callback<CaptureImage, Settles>>,
    enricher: Option<Callback<Program, MaybeAsync<Option<Enrichment>>>>,
    chapters: Option<Callback<MediaInfo, MaybeAsync<Vec<Chapter>>>>,
    sink: Option<Callback<SinkFile, Settles>>,
    region: Option<RegionProcessor>,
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
    let generation = bridge.generation.load(Ordering::SeqCst);
    cx.start(async move {
        loop {
            let message = bridge.inbox.next().await;
            if bridge.generation.load(Ordering::SeqCst) != generation {
                bridge.inbox.unshift(message);
                return;
            }
            deliver(message).await;
        }
    });
}

async fn deliver(message: ToPlugin) {
    match message {
        ToPlugin::Event(event) => {
            let name = event.name();
            let listeners: Vec<_> = LOCAL.with(|l| {
                l.borrow().listeners.iter().filter(|(_, n, _)| n == name).map(|(_, _, c)| c.clone()).collect()
            });
            let data = event.data();
            for listener in listeners {
                if let Err(e) = listener.call_async(data.clone()).await {
                    log::warn!("listener of {name}: {e}");
                }
            }
        }
        ToPlugin::Command { id } => {
            if let Some(run) = LOCAL.with(|l| l.borrow().commands.get(&id).cloned())
                && let Err(e) = run.call_async(()).await
            {
                log::warn!("command {id}: {e}");
            }
        }
        ToPlugin::Enrich { program, reply } => {
            let result = match LOCAL.with(|l| l.borrow().enricher.clone()) {
                Some(f) => f.call_async(program).await.map(|r| r.0),
                None => Err("no enricher".into()),
            };
            let _ = reply.send(result);
        }
        ToPlugin::Chapters { media, reply } => {
            let result = match LOCAL.with(|l| l.borrow().chapters.clone()) {
                Some(f) => f.call_async(media).await.map(|r| r.0),
                None => Err("no chapter provider".into()),
            };
            let _ = reply.send(result);
        }
        ToPlugin::Sink { file, reply } => {
            let result = match LOCAL.with(|l| l.borrow().sink.clone()) {
                Some(f) => f.call_async(file).await.map(|_| ()),
                None => Err("no sink".into()),
            };
            let _ = reply.send(result);
        }
        ToPlugin::CaptureAction { id, image, reply } => {
            let result = match LOCAL.with(|l| l.borrow().capture_actions.get(&id).cloned()) {
                Some(f) => f.call_async(image).await.map(|_| ()),
                None => Err(format!("no capture action {id}")),
            };
            let _ = reply.send(result);
        }
        ToPlugin::Region { data, width, height, reply } => {
            let result = match LOCAL.with(|l| l.borrow().region.clone()) {
                Some(f) => f.call_async((data, width, height)).await,
                None => Err("no region processor".into()),
            };
            let _ = reply.send(result);
        }
    }
}

fn valid_command_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

/// Whether `shortcut` is `[modifier-]*key` in marin's keymap syntax.
fn valid_shortcut(shortcut: &str) -> bool {
    const MODIFIERS: [&str; 8] = ["ctrl", "alt", "shift", "fn", "secondary", "cmd", "super", "win"];
    let parts: Vec<_> = shortcut.split('-').collect();
    let (key, modifiers) = match parts.as_slice() {
        [.., "", ""] if shortcut.ends_with("--") => ("-", &parts[..parts.len() - 2]),
        [modifiers @ .., key] => (*key, modifiers),
        [] => return false,
    };
    !key.is_empty() && modifiers.iter().all(|m| MODIFIERS.contains(&m.to_ascii_lowercase().as_str()))
}

mod lit {
    //! String literal types for the overloads of `Marin.on`.
    use nsh_core::element::{JsHost, JsIn, JsOwned, JsValue, PropError, TsTypes};

    macro_rules! literals {
        ($($ty:ident = $lit:literal),* $(,)?) => {$(
            pub struct $ty;
            impl JsValue for $ty {
                fn ts_type(_types: &mut TsTypes) -> String {
                    format!("{:?}", $lit)
                }
                fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
                    match String::from_js(value)?.as_str() {
                        $lit => Ok($ty),
                        other => Err(PropError(format!("expected {:?}, got {other:?}", $lit))),
                    }
                }
                fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
                    $lit.to_owned().to_js(host)
                }
            }
        )*};
    }

    literals!(
        Player = "player",
        Program = "program",
        Recording = "recording",
        CaptureSaved = "captureSaved",
        Tune = "tune",
        Settings = "settings",
    );
}

/// The player: its state, settings, notifications, commands, events and extension points.
#[module]
pub struct Marin;

#[module]
impl Marin {
    /// Binds this view to its plugin with the token the host passed in `host.params.marin`. Call it
    /// first, before anything else of `Marin`.
    pub fn attach(token: String) -> bool {
        let found = VIEWS.lock().unwrap().as_ref().and_then(|m| m.get(&token).cloned());
        if let Some(bridge) = &found {
            bridge.generation.fetch_add(1, Ordering::SeqCst);
            bridge.reset();
        }
        let ok = found.is_some();
        LOCAL.with(|l| *l.borrow_mut() = Local { bridge: found, ..Local::default() });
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
    pub fn program() -> Option<Program> {
        bridge().and_then(|b| b.shared.program.lock().unwrap().clone())
    }

    /// The plugin's settings: what the user saved, over the manifest's defaults. The `settings`
    /// event brings new ones.
    pub fn settings() -> SettingValues {
        SettingValues(bridge().map(|b| b.shared.settings.lock().unwrap().clone()).unwrap_or_default())
    }

    /// Shows `text` over the player (cut at 512 characters).
    pub fn notify(text: String, level: Option<NotifyLevel>) {
        if let Some(b) = bridge() {
            let text: String = text.chars().take(MAX_NOTIFY_CHARS).collect();
            b.send_out(|plugin| Outgoing::Notify { plugin, text, level: level.unwrap_or_default() });
        }
    }

    /// Adds a command to the palette and the keymap, with its default shortcuts; `run` runs when
    /// the user picks it or presses one. Registering an id again replaces it.
    pub fn register_command(spec: CommandSpec, run: Callback, cx: CallCx<'_>) -> Result<(), String> {
        if !valid_command_id(&spec.id) {
            return Err(format!("command id `{}` is not 1-64 of a-z 0-9 . _ -", spec.id));
        }
        if let Some(bad) = spec.shortcuts.iter().find(|s| !valid_shortcut(s)) {
            return Err(format!("shortcut `{bad}` is not [modifier-]*key"));
        }
        let Some(b) = bridge() else { return Err("not attached to a plugin".into()) };
        LOCAL.with(|l| l.borrow_mut().commands.insert(spec.id.clone(), run));
        {
            let mut commands = b.commands.lock().unwrap();
            commands.retain(|c| c.id != spec.id);
            commands.push(spec);
        }
        b.send_out(|plugin| Outgoing::Commands { plugin });
        start_pump(&cx);
        Ok(())
    }

    /// Adds a button to the capture window; `run` gets the selected frame, rendered as a save would
    /// render it, when the user presses it. The button shows busy until `run` settles, and an error
    /// it throws is shown in the window. Registering an id again replaces it.
    pub fn register_capture_action(
        spec: CaptureActionSpec,
        #[args(image)] run: Callback<CaptureImage, Settles>,
        cx: CallCx<'_>,
    ) -> Result<(), String> {
        if !valid_command_id(&spec.id) {
            return Err(format!("capture action id `{}` is not 1-64 of a-z 0-9 . _ -", spec.id));
        }
        let Some(b) = bridge() else { return Err("not attached to a plugin".into()) };
        LOCAL.with(|l| l.borrow_mut().capture_actions.insert(spec.id.clone(), run));
        {
            let mut actions = b.capture_actions.lock().unwrap();
            actions.retain(|a| a.id != spec.id);
            actions.push(spec);
        }
        b.send_out(|plugin| Outgoing::Commands { plugin });
        start_pump(&cx);
        Ok(())
    }

    /// Calls `listener` with every event of that name the player emits; returns a function that
    /// stops it.
    #[overload(fn(event: lit::Player, #[args(state)] listener: Callback<PlayerState>) -> Stop)]
    #[overload(fn(event: lit::Program, #[args(program)] listener: Callback<Option<Program>>) -> Stop)]
    #[overload(fn(event: lit::Recording, #[args(recording)] listener: Callback<crate::api::Recording>) -> Stop)]
    #[overload(fn(event: lit::CaptureSaved, #[args(capture)] listener: Callback<crate::api::CaptureSaved>) -> Stop)]
    #[overload(fn(event: lit::Tune, #[args(tune)] listener: Callback<crate::api::Tune>) -> Stop)]
    #[overload(fn(event: lit::Settings, #[args(settings)] listener: Callback<SettingValues>) -> Stop)]
    pub fn on(event: String, listener: Callback<JsonValue>, cx: CallCx<'_>) -> Stop {
        let bound = bridge();
        if let Some(b) = &bound {
            *b.listening.lock().unwrap().entry(event.clone()).or_default() += 1;
        }
        let id = LOCAL.with(|l| {
            let mut l = l.borrow_mut();
            l.next += 1;
            let id = l.next;
            l.listeners.push((id, event.clone(), listener));
            id
        });
        start_pump(&cx);
        Stop::new(move || {
            let removed = LOCAL.with(|l| {
                let mut l = l.borrow_mut();
                let before = l.listeners.len();
                l.listeners.retain(|(i, _, _)| *i != id);
                before != l.listeners.len()
            });
            if removed && let Some(b) = bound {
                b.unlisten(&event);
            }
        })
    }

    /// Makes `enrich` the plugin's enricher: given a programme, it returns metadata to merge, or
    /// `null` when it knows nothing.
    pub fn provide_enricher(#[args(program)] enrich: Callback<Program, MaybeAsync<Option<Enrichment>>>, cx: CallCx<'_>) {
        LOCAL.with(|l| l.borrow_mut().enricher = Some(enrich));
        provided(|p| p.enricher = true);
        start_pump(&cx);
    }

    /// Makes `provide` the plugin's chapter provider: given a file, it returns chapters for the
    /// player's timeline.
    pub fn provide_chapters(#[args(media)] provide: Callback<MediaInfo, MaybeAsync<Vec<Chapter>>>, cx: CallCx<'_>) {
        LOCAL.with(|l| l.borrow_mut().chapters = Some(provide));
        provided(|p| p.chapters = true);
        start_pump(&cx);
    }

    /// Makes `send` the plugin's sink: it gets each capture or recording the user sends to it.
    pub fn provide_sink(#[args(file)] send: Callback<SinkFile, Settles>, cx: CallCx<'_>) {
        LOCAL.with(|l| l.borrow_mut().sink = Some(send));
        provided(|p| p.sink = true);
        start_pump(&cx);
    }

    /// Makes `process` the processor of `region` of each frame (at most 512×512 pixels): it gets
    /// the region as yuv420p (the Y, U and V planes in turn), its width and height, and returns
    /// the bytes to show. Whole-frame work belongs in a native filter (`setFilters`).
    pub fn provide_region_processor(
        region: Region,
        #[args(frame, width, height)] process: RegionProcessor,
        cx: CallCx<'_>,
    ) -> Result<(), String> {
        if region.width == 0 || region.height == 0 || region.width.saturating_mul(region.height) > MAX_REGION_PIXELS {
            return Err(format!("a region is 1 to {MAX_REGION_PIXELS} pixels"));
        }
        LOCAL.with(|l| l.borrow_mut().region = Some(process));
        provided(|p| p.region = Some(region));
        start_pump(&cx);
        Ok(())
    }

    /// Opens the plugin's window `id` (declared in the manifest's `windows`), or brings it forward
    /// when it is open. It closes when the user closes it, `closeWindow` runs, or the plugin is
    /// turned off.
    pub fn open_window(id: String) -> Result<(), String> {
        let b = window_bridge(&id)?;
        b.send_out(|plugin| Outgoing::OpenWindow { plugin, id });
        Ok(())
    }

    /// Closes the plugin's window `id` if it is open.
    pub fn close_window(id: String) -> Result<(), String> {
        let b = window_bridge(&id)?;
        b.send_out(|plugin| Outgoing::CloseWindow { plugin, id });
        Ok(())
    }

    /// Replaces the plugin's native filters with `filters`, applied in order to every frame; `[]`
    /// turns them off.
    pub fn set_filters(filters: Vec<FilterSpec>) {
        if let Some(b) = bridge() {
            b.send_out(|plugin| Outgoing::Filters { plugin, filters });
        }
    }
}

fn window_bridge(id: &str) -> Result<Arc<Bridge>, String> {
    let b = bridge().ok_or("not attached to a plugin")?;
    if !b.windows.iter().any(|w| w == id) {
        return Err(format!("no window `{id}` in plugin.json"));
    }
    Ok(b)
}

fn provided(set: impl FnOnce(&mut crate::bridge::Provides)) {
    if let Some(b) = bridge() {
        set(&mut b.provides.lock().unwrap());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_follow_the_keymap_syntax() {
        for ok in ["h", "secondary-shift-h", "ctrl--", "alt-f4", "cmd-k"] {
            assert!(valid_shortcut(ok), "{ok}");
        }
        for bad in ["", "mod-k", "ctrl-", "shift-ctrl-"] {
            assert!(!valid_shortcut(bad), "{bad}");
        }
    }
}
