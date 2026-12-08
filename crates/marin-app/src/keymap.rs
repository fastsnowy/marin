//! GPUI key bindings built from the core shortcut registry, rebinding app-wide when `Prefs` or
//! `Plugins` changes.

use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, OperatingSystem};
use marin_plugin_host::{Host, StepRef, World};

pub use marin_player_core::keymap::*;

use crate::plugins::{self, Plugins};
use crate::prefs::{self, Prefs};
use crate::state::Settings;
use crate::{
    BackSecond, Capture, CloseCapture, CloseGuide, ClosePanel, CloseSearch, CopyFrame, ForwardSecond, GuideDown, GuideLeft, GuideNow, GuidePageDown,
    GuidePageUp, GuideRight, GuideUp, NextBand, NextChannel, NextChapter, NextFrame, OpenFile, OpenGuide, OpenLibrary, OpenSearch, PrevChannel,
    PrevChapter, PrevFrame, RunPluginCommand, SaveFrame, SearchNext, SendToSink, ToggleAlwaysOnTop, ToggleAnime, TogglePause, TogglePluginStep, ToggleProgramInfo,
    ToggleRecording, search, settings, setup,
};


fn action(command: Command) -> Box<dyn Action> {
    match command {
        Command::TogglePause => Box::new(TogglePause),
        Command::PrevChannel => Box::new(PrevChannel),
        Command::NextChannel => Box::new(NextChannel),
        Command::Capture => Box::new(Capture),
        Command::ToggleRecording => Box::new(ToggleRecording),
        Command::ToggleAlwaysOnTop => Box::new(ToggleAlwaysOnTop),
        Command::OpenGuide => Box::new(OpenGuide),
        Command::OpenLibrary => Box::new(OpenLibrary),
        Command::OpenFile => Box::new(OpenFile),
        Command::ToggleProgramInfo => Box::new(ToggleProgramInfo),
        Command::PrevChapter => Box::new(PrevChapter),
        Command::NextChapter => Box::new(NextChapter),
        Command::ClosePanel => Box::new(ClosePanel),
        Command::CloseGuide => Box::new(CloseGuide),
        Command::GuideUp => Box::new(GuideUp),
        Command::GuideDown => Box::new(GuideDown),
        Command::GuidePageUp => Box::new(GuidePageUp),
        Command::GuidePageDown => Box::new(GuidePageDown),
        Command::GuideLeft => Box::new(GuideLeft),
        Command::GuideRight => Box::new(GuideRight),
        Command::GuideNow => Box::new(GuideNow),
        Command::NextBand => Box::new(NextBand),
        Command::ToggleAnime => Box::new(ToggleAnime),
        Command::OpenSearch => Box::new(OpenSearch),
        Command::PrevFrame => Box::new(PrevFrame),
        Command::NextFrame => Box::new(NextFrame),
        Command::BackSecond => Box::new(BackSecond),
        Command::ForwardSecond => Box::new(ForwardSecond),
        Command::SaveFrame => Box::new(SaveFrame),
        Command::CopyFrame => Box::new(CopyFrame),
        Command::CloseCapture => Box::new(CloseCapture),
    }
}

/// The core keystroke OS for GPUI's reported platform.
pub fn os(cx: &App) -> Os {
    match cx.platform_info().os {
        OperatingSystem::Mac | OperatingSystem::Ios => Os::Mac,
        OperatingSystem::Windows => Os::Windows,
        _ => Os::Linux,
    }
}

fn plugin_action(world: World, step: StepRef) -> Box<dyn Action> {
    match world {
        World::Sink => Box::new(SendToSink { step }),
        World::Command => Box::new(RunPluginCommand { step }),
        World::Processor | World::Enricher | World::Overlay | World::Panel | World::Chapter => Box::new(TogglePluginStep { step }),
    }
}

/// Fixed non-rebindable bindings for text editing, search navigation, and dialog controls.
fn fixed_bindings() -> Vec<KeyBinding> {
    let is_mac = cfg!(target_os = "macos");
    let (select_all, copy, cut, paste) = if is_mac {
        ("cmd-a", "cmd-c", "cmd-x", "cmd-v")
    } else {
        ("ctrl-a", "ctrl-c", "ctrl-x", "ctrl-v")
    };
    let mut bindings = vec![
        KeyBinding::new("escape", settings::CloseSettings, Some("SettingsWindow")),
        KeyBinding::new("enter", setup::Start, Some("Setup")),
        KeyBinding::new("enter", SearchNext, Some("Guide && Search")),
        KeyBinding::new("escape", CloseSearch, Some("Guide && Search")),
        KeyBinding::new("backspace", search::Backspace, Some("Search")),
        KeyBinding::new("delete", search::Delete, Some("Search")),
        KeyBinding::new("left", search::Left, Some("Search")),
        KeyBinding::new("right", search::Right, Some("Search")),
        KeyBinding::new("home", search::Home, Some("Search")),
        KeyBinding::new("end", search::End, Some("Search")),
        KeyBinding::new("shift-left", search::SelectLeft, Some("Search")),
        KeyBinding::new("shift-right", search::SelectRight, Some("Search")),
        KeyBinding::new("shift-home", search::SelectHome, Some("Search")),
        KeyBinding::new("shift-end", search::SelectEnd, Some("Search")),
        KeyBinding::new(select_all, search::SelectAll, Some("Search")),
        KeyBinding::new(copy, search::Copy, Some("Search")),
        KeyBinding::new(cut, search::Cut, Some("Search")),
        KeyBinding::new(paste, search::Paste, Some("Search")),
    ];
    if is_mac {
        bindings.extend([
            KeyBinding::new("cmd-left", search::Home, Some("Search")),
            KeyBinding::new("cmd-right", search::End, Some("Search")),
            KeyBinding::new("shift-cmd-left", search::SelectHome, Some("Search")),
            KeyBinding::new("shift-cmd-right", search::SelectEnd, Some("Search")),
        ]);
    }
    bindings
}

/// Builds GPUI `KeyBinding`s from `settings` and installed `host` plugins, skipping any stored
/// keystroke that fails to parse.
pub fn bindings(settings: &Settings, host: Option<&Host>, cx: &App) -> Vec<KeyBinding> {
    let mut out = Vec::new();
    for s in COMMANDS {
        let pred = KeyBindingContextPredicate::parse(s.context).ok().map(Rc::new);
        for raw in effective_keys(settings, s.command) {
            match KeyBinding::load(&raw, action(s.command), pred.clone(), false, None, cx) {
                Ok(binding) => out.push(binding),
                Err(e) => eprintln!("marin: skipping invalid keystroke {raw:?} for {:?}: {e}", s.command),
            }
        }
    }
    for pc in plugin_commands(host) {
        let pred = KeyBindingContextPredicate::parse(pc.context).ok().map(Rc::new);
        for raw in effective_plugin_keys(settings, &pc.step, &pc.defaults) {
            match KeyBinding::load(&raw, plugin_action(pc.world, pc.step.clone()), pred.clone(), false, None, cx) {
                Ok(binding) => out.push(binding),
                Err(e) => eprintln!("marin: skipping invalid keystroke {raw:?} for {}: {e}", pc.step),
            }
        }
    }
    out
}

fn apply(settings: &Settings, host: Option<&Host>, cx: &mut App) {
    cx.clear_key_bindings();
    let mut all = fixed_bindings();
    all.extend(bindings(settings, host, cx));
    cx.bind_keys(all);
}

/// Binds the initial keymap and observes both `Prefs` and `Plugins` so shortcut changes or newly
/// loaded/uninstalled plugins apply immediately.
pub fn install(cx: &mut App) {
    let initial = prefs::get(cx).clone();
    let host = plugins::host(cx);
    apply(&initial, host.as_deref(), cx);
    let last = std::rc::Rc::new(std::cell::RefCell::new(snapshot(&initial, host.as_deref())));

    let refresh = {
        let last = last.clone();
        move |cx: &mut App| {
            let host = plugins::host(cx);
            let current = snapshot(prefs::get(cx), host.as_deref());
            let mut prev = last.borrow_mut();
            if current != *prev {
                *prev = current;
                drop(prev);
                let settings = prefs::get(cx).clone();
                apply(&settings, host.as_deref(), cx);
            }
        }
    };

    let refresh_plugins = refresh.clone();
    cx.observe_global::<Prefs>(refresh).detach();
    cx.observe_global::<Plugins>(refresh_plugins).detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_and_plugin_world_maps_to_its_action() {
        assert_eq!(action(Command::Capture).name(), Capture.name());
        assert_eq!(action(Command::CloseCapture).name(), CloseCapture.name());
        let step: StepRef = "dev.test.hud/copy-title".parse().unwrap();
        assert_eq!(plugin_action(World::Command, step.clone()).name(), RunPluginCommand { step: step.clone() }.name());
        assert_eq!(plugin_action(World::Sink, step.clone()).name(), SendToSink { step: step.clone() }.name());
        assert_eq!(plugin_action(World::Panel, step.clone()).name(), TogglePluginStep { step }.name());
    }
}
