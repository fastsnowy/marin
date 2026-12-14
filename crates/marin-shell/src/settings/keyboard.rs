//! The ホットキー page: every rebindable command by group, the enabled plugins' commands and
//! buttons, their keys, conflicts within their context, and recording a new key or mouse button.

use marin_player_core::keymap::{self, BindingTarget, Command, GROUPS, Keystroke, Modifiers, Os, PluginBinding};
use marin_player_core::state::Settings;
use nsh_core::keyboard::{KeyCapture, KeyEvent};
use nsh_core::prelude::*;

use super::model::{self, Recorded};
use super::rows::group_heading;
use super::{State, edit};
use crate::icons::{Icon, icon};
use crate::kit::{button, icon_button};
use crate::theme::{ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_HOVER, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, WARN, c};

/// What a row binds keys to: a built-in command, or a plugin's command or button.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Builtin(Command),
    Plugin(PluginBinding),
}

impl Target {
    fn keys(&self, st: &Settings) -> Vec<String> {
        match self {
            Target::Builtin(command) => keymap::effective_keys(st, *command),
            Target::Plugin(binding) => keymap::effective_plugin_command_keys(st, binding),
        }
    }

    fn set_keys(&self, st: &mut Settings, keys: Vec<String>) {
        match self {
            Target::Builtin(command) => keymap::set_keys(st, *command, keys),
            Target::Plugin(binding) => keymap::set_plugin_command_keys(st, binding, keys),
        }
    }

    fn overridden(&self, st: &Settings) -> bool {
        match self {
            Target::Builtin(command) => keymap::is_overridden(st, *command),
            Target::Plugin(binding) => st.plugin_command_keys.contains_key(&binding.settings_key()),
        }
    }

    fn reset(&self, st: &mut Settings) {
        match self {
            Target::Builtin(command) => drop(st.keys.remove(command)),
            Target::Plugin(binding) => drop(st.plugin_command_keys.remove(&binding.settings_key())),
        }
    }

    /// `(key, labels of what else it is bound to)` for each of its keys that clashes.
    fn conflicts(&self, st: &Settings, plugins: &[PluginBinding], os: Os) -> Option<Vec<(String, Vec<String>)>> {
        match self {
            Target::Builtin(command) => keymap::conflicts(st, os).remove(&BindingTarget::Command(*command)),
            Target::Plugin(binding) => keymap::plugin_command_conflicts(st, plugins, os).remove(&binding.target()),
        }
    }
}

/// The enabled plugins' commands and buttons, as the keymap binds them.
fn plugin_bindings(s: State) -> Vec<PluginBinding> {
    #[cfg(feature = "js")]
    return s.plugins.listing.with(|l| l.bindings());
    #[cfg(not(feature = "js"))]
    {
        let _ = s;
        Vec::new()
    }
}

pub fn page(s: State) -> AnyElement {
    let any_override = s.read(|st| !st.keys.is_empty() || !st.plugin_command_keys.is_empty());
    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .pt(px(12.))
        .child(text("変更はプレーヤー・番組表・キャプチャにすぐ反映されます。+ を押してから割り当てたいキー、またはマウスの中ボタン・サイドボタンを押してください。").flex_1().text_size(px(SMALL)).text_color(c(TEXT_2)))
        .child(when(
            move || any_override.get(),
            || {
                button("すべてデフォルトに戻す", Some(Icon::Back), false, || {
                    edit(|st| {
                        st.keys.clear();
                        st.plugin_command_keys.clear();
                    })
                })
                .h(px(28.))
                .px(px(10.))
            },
        ));
    let groups = GROUPS.iter().map(|&group| {
        view()
            .child(group_heading(group))
            .child(keymap::COMMANDS.iter().filter(|spec| spec.group == group).map(|spec| row(s, Target::Builtin(spec.command), spec.label.to_owned())).collect::<Vec<_>>())
    });
    let plugins = dynamic(move || {
        let bindings = plugin_bindings(s);
        (!bindings.is_empty()).then(|| {
            view().child(group_heading("プラグイン")).child(bindings.into_iter().map(|b| {
                let label = b.label.clone();
                row(s, Target::Plugin(b), label)
            }).collect::<Vec<_>>())
        })
    });
    // On the page rather than the recorder chip: the pointer need not rest on the chip when a side
    // button is pressed.
    let mouse = move |e: &MouseEvent| {
        let Some(target) = s.recording.get_untracked() else { return };
        let Some(name) = e.button.and_then(crate::keys::mouse_button_name) else { return };
        let m = e.modifiers;
        let modifiers = Modifiers { control: m.ctrl, alt: m.alt, shift: m.shift, platform: m.cmd, function: false };
        add_key(s, target, Keystroke { modifiers, key: name.to_owned() }.unparse(Os::current()));
    };
    view().on_mouse_up(mouse).child(header).child(groups.collect::<Vec<_>>()).child(plugins).into_element()
}

/// One command or button: its label, its keys (each removable), + to record another, and a reset
/// while it differs from its defaults.
fn row(s: State, target: Target, label: String) -> AnyElement {
    let os = Os::current();
    let keys = s.read({
        let target = target.clone();
        move |st| target.keys(st)
    });
    let overridden = s.read({
        let target = target.clone();
        move |st| target.overridden(st)
    });
    let conflicts = computed({
        let target = target.clone();
        move || {
            let plugins = if matches!(target, Target::Plugin(_)) { plugin_bindings(s) } else { Vec::new() };
            s.view.with(|v| target.conflicts(&v.settings, &plugins, os))
        }
    });
    let recording = computed({
        let target = target.clone();
        move || s.recording.with(|r| r.as_ref() == Some(&target))
    });
    let chips = dynamic({
        let target = target.clone();
        move || {
            let conflicted = conflicts.get().unwrap_or_default();
            let list = keys.get();
            let empty = list.is_empty() && !recording.get();
            let mut out: Vec<AnyElement> = list.into_iter().map(|raw| chip(target.clone(), raw.clone(), conflicted.iter().any(|(k, _)| *k == raw), os).into_element()).collect();
            if empty {
                out.push(text("未割り当て").text_size(px(CAPTION)).text_color(c(TEXT_3)).into_element());
            }
            out
        }
    });
    let add = dynamic({
        let target = target.clone();
        move || if recording.get() { recorder(s, target.clone()).into_element() } else { add_button(s, target.clone()).into_element() }
    });
    let reset = when(
        move || overridden.get(),
        move || {
            let target = target.clone();
            icon_button(24., || Icon::Back, || false, move || {
                let target = target.clone();
                edit(move |st| target.reset(st));
            })
        },
    );
    let note = dynamic(move || {
        conflicts.get().map(|list| {
            let msg = list.iter().map(|(k, others)| format!("{} が「{}」と競合しています", keymap::format_key(k, os), others.join("・"))).collect::<Vec<_>>().join(" / ");
            view().flex_row().items_center().gap(px(5.)).child(icon(Icon::Alert, 12., WARN)).child(text(msg).flex_1().text_size(px(CAPTION)).text_color(c(WARN)))
        })
    });
    view()
        .py(px(10.))
        .gap(px(6.))
        .border_b_1()
        .border_color(move || c(if conflicts.with(Option::is_some) { WARN } else { BORDER }))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(text(label).flex_1().truncate().text_size(px(BODY)).text_color(c(TEXT)))
                .child(view().flex_row().flex_wrap().items_center().justify_end().gap(px(6.)).child(chips).child(add).child(reset)),
        )
        .child(note)
        .into_element()
}

fn chip(target: Target, raw: String, conflicted: bool, os: Os) -> View {
    let remove = raw.clone();
    view()
        .flex_row()
        .flex_none()
        .h(px(26.))
        .pl(px(9.))
        .pr(px(5.))
        .gap(px(6.))
        .items_center()
        .rounded(px(R_MD - 4.))
        .border_1()
        .bg(c(if conflicted { 0xFFB34024 } else { FILL }))
        .border_color(c(if conflicted { WARN } else { BORDER }))
        .child(text(keymap::format_key(&raw, os)).text_size(px(SMALL)).text_color(c(if conflicted { WARN } else { TEXT })))
        .child(
            view()
                .w(px(16.))
                .h(px(16.))
                .rounded_full()
                .items_center()
                .justify_center()
                .hover(|st| st.bg(c(FILL_HOVER)))
                .cursor(Cursor::Pointer)
                .on_press(move || {
                    let (target, remove) = (target.clone(), remove.clone());
                    println!("settings: key {target:?} remove {remove}");
                    edit(move |st| {
                        let mut keys = target.keys(st);
                        keys.retain(|k| *k != remove);
                        target.set_keys(st, keys);
                    });
                })
                .child(icon(Icon::Close, 10., TEXT_2)),
        )
}

fn add_button(s: State, target: Target) -> View {
    view()
        .flex_none()
        .h(px(26.))
        .px(px(9.))
        .items_center()
        .justify_center()
        .rounded(px(R_MD - 4.))
        .bg(c(FILL))
        .border_1()
        .border_color(c(BORDER))
        .hover(|st| st.bg(c(FILL_HOVER)))
        .cursor(Cursor::Pointer)
        .on_press(move || s.recording.set(Some(target.clone())))
        .child(text("+").text_size(px(BODY)).text_color(c(TEXT_2)))
}

/// Takes the keyboard while shown; the next key pressed becomes one of `target`'s keys.
fn recorder(s: State, target: Target) -> View {
    let element = element_ref();
    let focused = stored(false);
    view()
        .element_ref(&element)
        .on_layout(move |_: &Bounds<Points>| {
            if !focused.replace(true) {
                element.focus();
            }
        })
        .focusable(true)
        .capture_keys(KeyCapture::All)
        .flex_none()
        .h(px(26.))
        .px(px(10.))
        .justify_center()
        .rounded(px(R_MD - 4.))
        .bg(c(ACCENT_SOFT))
        .border_1()
        .border_color(c(ACCENT))
        .cursor(Cursor::Pointer)
        .on_press(move || s.recording.set(None))
        .on_blur(move || s.recording.set(None))
        .on_key_down(move |e: &KeyEvent| record(s, target.clone(), e))
        .child(text("キーまたはマウスボタンを押してください…").text_size(px(SMALL)).text_color(c(TEXT)))
}

fn record(s: State, target: Target, e: &KeyEvent) {
    if e.repeat {
        return;
    }
    let m = e.modifiers;
    let modifiers = Modifiers { control: m.ctrl, alt: m.alt, shift: m.shift, platform: m.cmd, function: false };
    match model::record_key(&e.key, &e.code, modifiers, Os::current()) {
        Recorded::Nothing => {}
        Recorded::Cancel => s.recording.set(None),
        Recorded::Key(raw) => add_key(s, target, raw),
    }
}

fn add_key(s: State, target: Target, raw: String) {
    println!("settings: key {target:?} add {raw}");
    s.recording.set(None);
    edit(move |st| {
        let mut keys = target.keys(st);
        if !keys.contains(&raw) {
            keys.push(raw);
        }
        target.set_keys(st, keys);
    });
}
