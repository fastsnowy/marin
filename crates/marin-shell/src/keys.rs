//! marin's shortcuts (`marin_player_core::keymap`) as nsh key bindings: each keystroke the
//! settings give a command is translated into nsh's keystroke syntax and bound in the window.

use marin_player_core::keymap::{self, COMMANDS, Command, Keystroke, Os};
use marin_player_core::state::Settings;
use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;

/// nsh's spelling of a marin keystroke (`secondary-o` is `cmd+o` on macOS), or `None` when nsh
/// cannot bind it.
pub fn translate(marin: &str) -> Option<String> {
    let k = Keystroke::parse(marin, Os::current())?;
    let m = k.modifiers;
    if m.function {
        return None;
    }
    let mut out = String::new();
    for (on, name) in [(m.control, "ctrl+"), (m.alt, "alt+"), (m.shift, "shift+"), (m.platform, "cmd+")] {
        if on {
            out.push_str(name);
        }
    }
    out.push_str(&k.key);
    let os = if cfg!(target_os = "macos") { nsh_core::platform::Os::MacOs } else { nsh_core::platform::Os::Windows };
    let parsed = nsh_core::keymap::Keystroke::parse_with(&out, cfg!(target_os = "macos")).ok()?;
    parsed.reserved(os).is_none().then_some(out)
}

/// The player window's bindings from `settings`: nsh keystrokes and the commands they run.
pub fn player_bindings(settings: &Settings) -> Vec<(String, Command)> {
    COMMANDS
        .iter()
        .filter(|s| s.context.starts_with("Player"))
        .flat_map(|s| keymap::effective_keys(settings, s.command).into_iter().filter_map(|k| translate(&k)).map(move |k| (k, s.command)))
        .collect()
}

/// Binds `bindings` in the current window while the current owner lives. They do not fire while
/// a text input has the keyboard focus, as marin's `Player && !Search` context says.
pub fn bind(bindings: &[(String, Command)], run: impl Fn(Command) + Clone + 'static) {
    let options = KeyOptions { when: When::NotEditing, over_focused: OverFocused::Pointer, ..KeyOptions::default() };
    for (keystroke, command) in bindings {
        let (command, run) = (*command, run.clone());
        on_key_with(keystroke, options, move |_| run(command));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marin_keystrokes_become_nsh_ones() {
        assert_eq!(translate("space").as_deref(), Some("space"));
        assert_eq!(translate("up").as_deref(), Some("up"));
        let secondary = if cfg!(target_os = "macos") { "cmd+o" } else { "ctrl+o" };
        assert_eq!(translate("secondary-o").as_deref(), Some(secondary));
        let settings_key = if cfg!(target_os = "macos") { "cmd+," } else { "ctrl+," };
        assert_eq!(translate("secondary-,").as_deref(), Some(settings_key));
        assert_eq!(translate("[").as_deref(), Some("["));
        assert_eq!(translate("shift-escape").as_deref(), Some("shift+escape"));
        let quit = if cfg!(target_os = "macos") { "cmd-q" } else { "alt-f4" };
        assert_eq!(translate(quit), None);
    }

    #[test]
    fn the_player_binds_its_defaults_and_follows_overrides() {
        let mut settings = Settings::default();
        let bindings = player_bindings(&settings);
        assert!(bindings.contains(&("space".into(), Command::TogglePause)));
        assert!(bindings.contains(&("down".into(), Command::NextChannel)));
        let settings_key = if cfg!(target_os = "macos") { "cmd+," } else { "ctrl+," };
        assert!(bindings.contains(&(settings_key.into(), Command::OpenSettings)));
        assert!(!bindings.iter().any(|(_, c)| *c == Command::GuideUp));
        keymap::set_keys(&mut settings, Command::TogglePause, vec!["k".into()]);
        let bindings = player_bindings(&settings);
        assert!(bindings.contains(&("k".into(), Command::TogglePause)));
        assert!(!bindings.contains(&("space".into(), Command::TogglePause)));
    }
}
