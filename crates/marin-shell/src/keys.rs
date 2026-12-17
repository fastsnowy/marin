//! marin's shortcuts (`marin_player_core::keymap`) as nsh key bindings: each keystroke the
//! settings give a command is translated into nsh's keystroke syntax and bound in the window.
//! Mouse-button shortcuts (`mouseback`, ...) are not nsh keystrokes: a window runs them from its
//! root view's `onMouseUp` through [`mouse_up`].

use marin_player_core::keymap::{self, COMMANDS, Command, Keystroke, Os};
use marin_player_core::state::Settings;
use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;

/// nsh's spelling of a marin keystroke (`secondary-o` is `cmd+o` on macOS), or `None` when nsh
/// cannot bind it. A mouse button keeps its marin name after the modifiers (`shift+mouseback`).
pub fn translate(marin: &str) -> Option<String> {
    let k = Keystroke::parse(marin, Os::current())?;
    let m = k.modifiers;
    if m.function {
        return None;
    }
    let mut out = modifier_prefix(m.control, m.alt, m.shift, m.platform);
    out.push_str(&k.key);
    if keymap::is_mouse_button(&k.key) {
        return Some(out);
    }
    let os = if cfg!(target_os = "macos") { nsh_core::platform::Os::MacOs } else { nsh_core::platform::Os::Windows };
    let parsed = nsh_core::keymap::Keystroke::parse_with(&out, cfg!(target_os = "macos")).ok()?;
    parsed.reserved(os).is_none().then_some(out)
}

fn modifier_prefix(ctrl: bool, alt: bool, shift: bool, cmd: bool) -> String {
    [(ctrl, "ctrl+"), (alt, "alt+"), (shift, "shift+"), (cmd, "cmd+")].into_iter().filter(|(on, _)| *on).map(|(_, name)| name).collect()
}

/// Whether a [`translate`]d keystroke is a mouse button, which nsh's `on_key` cannot bind.
pub fn is_mouse(keystroke: &str) -> bool {
    keystroke.rsplit('+').next().is_some_and(keymap::is_mouse_button)
}

/// marin's key name for a mouse button a shortcut can use.
pub fn mouse_button_name(button: MouseButton) -> Option<&'static str> {
    match button {
        MouseButton::Middle => Some("mousemiddle"),
        MouseButton::Back => Some("mouseback"),
        MouseButton::Forward => Some("mouseforward"),
        MouseButton::Left | MouseButton::Right => None,
    }
}

/// The released button of `e` with its modifiers, in [`translate`]'s spelling.
fn mouse_keystroke(e: &MouseEvent) -> Option<String> {
    let name = mouse_button_name(e.button?)?;
    let m = e.modifiers;
    let mut out = modifier_prefix(m.ctrl, m.alt, m.shift, m.cmd);
    out.push_str(name);
    Some(out)
}

/// The player window's bindings from `settings`: nsh keystrokes and the commands they run.
pub fn player_bindings(settings: &Settings) -> Vec<(String, Command)> {
    COMMANDS
        .iter()
        .filter(|s| s.context.starts_with("Player"))
        .flat_map(|s| keymap::effective_keys(settings, s.command).into_iter().filter_map(|k| translate(&k)).map(move |k| (k, s.command)))
        .collect()
}

/// Binds the keyboard ones of `bindings` in the current window while the current owner lives.
/// They do not fire while a text input has the keyboard focus, as marin's `Player && !Search`
/// context says.
pub fn bind(bindings: &[(String, Command)], run: impl Fn(Command) + Clone + 'static) {
    let options = KeyOptions { when: When::NotEditing, over_focused: OverFocused::Pointer, ..KeyOptions::default() };
    for (keystroke, command) in bindings.iter().filter(|(k, _)| !is_mouse(k)) {
        let (command, run) = (*command, run.clone());
        on_key_with(keystroke, options, move |_| run(command));
    }
}

/// What the mouse button released in `e` is bound to in `bindings`, if anything.
pub fn mouse_up<T: Clone>(bindings: &[(String, T)], e: &MouseEvent) -> Option<T> {
    let pressed = mouse_keystroke(e)?;
    bindings.iter().find(|(k, _)| *k == pressed).map(|(_, target)| target.clone())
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
        assert_eq!(translate("=").as_deref(), Some("="));
        assert_eq!(translate("-").as_deref(), Some("-"));
        let sec_eq = if cfg!(target_os = "macos") { "cmd+=" } else { "ctrl+=" };
        let sec_dash = if cfg!(target_os = "macos") { "cmd+-" } else { "ctrl+-" };
        let sec_shift_c = if cfg!(target_os = "macos") { "shift+cmd+c" } else { "ctrl+shift+c" };
        assert_eq!(translate("secondary-=").as_deref(), Some(sec_eq));
        assert_eq!(translate("secondary--").as_deref(), Some(sec_dash));
        assert_eq!(translate("shift-c").as_deref(), Some("shift+c"));
        assert_eq!(translate("secondary-shift-c").as_deref(), Some(sec_shift_c));
        let quit = if cfg!(target_os = "macos") { "cmd-q" } else { "alt-f4" };
        assert_eq!(translate(quit), None);
        assert_eq!(translate("shift-mouseback").as_deref(), Some("shift+mouseback"));
        assert!(is_mouse("shift+mouseback") && !is_mouse("ctrl++") && !is_mouse("m"));
    }

    #[test]
    fn mouse_buttons_find_their_binding_with_the_modifiers_held() {
        let bindings = vec![("mouseback".to_owned(), Command::PrevChannel), ("shift+mouseforward".to_owned(), Command::NextChannel)];
        let released = |button, shift| {
            let modifiers = nsh_core::keymap::Modifiers { shift, ..Default::default() };
            MouseEvent::released(Point::default(), Point::default(), modifiers, button)
        };
        assert_eq!(mouse_up(&bindings, &released(MouseButton::Back, false)), Some(Command::PrevChannel));
        assert_eq!(mouse_up(&bindings, &released(MouseButton::Back, true)), None);
        assert_eq!(mouse_up(&bindings, &released(MouseButton::Forward, true)), Some(Command::NextChannel));
        assert_eq!(mouse_up(&bindings, &released(MouseButton::Left, false)), None);
        assert_eq!(mouse_up(&bindings, &MouseEvent::default()), None);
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
        keymap::set_keys(&mut settings, Command::PrevChannel, vec!["up".into(), "mouseback".into()]);
        assert!(player_bindings(&settings).contains(&("mouseback".into(), Command::PrevChannel)));
    }
}
