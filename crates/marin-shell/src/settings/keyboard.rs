//! The ホットキー page: every rebindable command by group, then the enabled plugins' commands, their
//! keys, conflicts within a context, and recording a new key or mouse button.

use marin_player_core::keymap::{self, GROUPS, Keystroke, Modifiers, Os, PluginBinding};
use nsh_core::keyboard::{KeyCapture, KeyEvent};
use nsh_core::prelude::*;

use super::model::{self, Conflicts, Recorded, Shortcut};
use super::rows::group_heading;
use super::{State, edit};
use crate::icons::{Icon, icon};
use crate::kit::{button, icon_button};
use crate::theme::{ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_HOVER, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, WARN, c};

pub fn page(s: State) -> AnyElement {
    let os = Os::current();
    let plugins = plugin_bindings(s);
    let conflicts = computed(move || s.view.with(|v| plugins.with(|p| model::conflicts(&v.settings, p, os))));
    let any_override = s.read(model::any_shortcut_overridden);
    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .pt(px(12.))
        .child(text("変更はプレーヤー・番組表・キャプチャにすぐ反映されます。+ を押してから割り当てたいキー、またはマウスの中ボタン・サイドボタンを押してください。").flex_1().text_size(px(SMALL)).text_color(c(TEXT_2)))
        .child(when(
            move || any_override.get(),
            || button("すべてデフォルトに戻す", Some(Icon::Back), false, || edit(model::reset_shortcuts)).h(px(28.)).px(px(10.)),
        ));
    let groups = GROUPS.iter().map(|&group| {
        let commands = keymap::COMMANDS.iter().filter(|spec| spec.group == group);
        view().child(group_heading(group)).child(commands.map(|spec| row(s, conflicts, Shortcut::Command(spec.command), spec.label.to_owned())).collect::<Vec<_>>())
    });
    let plugin_group = dynamic(move || {
        let bindings = plugins.get();
        (!bindings.is_empty()).then(|| {
            let rows = bindings.into_iter().map(|b| {
                let label = b.label.clone();
                row(s, conflicts, Shortcut::Plugin(b), label)
            });
            view().child(group_heading("プラグイン")).child(rows.collect::<Vec<_>>())
        })
    });
    // On the page rather than the recorder chip: the pointer need not rest on the chip when a side
    // button is pressed.
    let mouse = move |e: &MouseEvent| {
        let Some(shortcut) = s.recording.get_untracked() else { return };
        let Some(name) = e.button.and_then(crate::keys::mouse_button_name) else { return };
        let m = e.modifiers;
        let modifiers = Modifiers { control: m.ctrl, alt: m.alt, shift: m.shift, platform: m.cmd, function: false };
        add_key(s, &shortcut, Keystroke { modifiers, key: name.to_owned() }.unparse(os));
    };
    view().on_mouse_up(mouse).child(header).child(groups.collect::<Vec<_>>()).child(plugin_group).into_element()
}

/// The enabled plugins' commands, followed while the page is open.
#[cfg(feature = "js")]
fn plugin_bindings(s: State) -> Memo<Vec<PluginBinding>> {
    computed(move || s.plugins.listing.with(|l| l.bindings()))
}

#[cfg(not(feature = "js"))]
fn plugin_bindings(_: State) -> Memo<Vec<PluginBinding>> {
    computed(Vec::new)
}

/// One command: its label, its keys (each removable), + to record another, and a reset while it
/// differs from its defaults.
fn row(s: State, conflicts: Memo<Conflicts>, shortcut: Shortcut, label: String) -> AnyElement {
    let os = Os::current();
    // Each closure below keeps a copy of its own.
    let of = || shortcut.clone();
    let (keys, overridden) = (of(), of());
    let keys = s.read(move |st| keys.keys(st));
    let overridden = s.read(move |st| overridden.is_overridden(st));
    let target = shortcut.target();
    let conflicts = computed(move || conflicts.with(|all| all.get(&target).cloned()));
    let recorded = of();
    let recording = computed(move || s.recording.with(|r| r.as_ref() == Some(&recorded)));
    let (chip_of, add_to, reset) = (of(), of(), of());
    let chips = dynamic(move || {
        let conflicted = conflicts.get().unwrap_or_default();
        let list = keys.get();
        let empty = list.is_empty() && !recording.get();
        let mut out: Vec<AnyElement> = list.into_iter().map(|raw| chip(chip_of.clone(), raw.clone(), conflicted.iter().any(|(k, _)| *k == raw), os).into_element()).collect();
        if empty {
            out.push(text("未割り当て").text_size(px(CAPTION)).text_color(c(TEXT_3)).into_element());
        }
        out
    });
    let add = dynamic(move || if recording.get() { recorder(s, add_to.clone()).into_element() } else { add_button(s, add_to.clone()).into_element() });
    let reset = when(move || overridden.get(), move || {
        let shortcut = reset.clone();
        icon_button(24., || Icon::Back, || false, move || {
            let shortcut = shortcut.clone();
            edit(move |st| shortcut.reset(st));
        })
    });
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

fn chip(shortcut: Shortcut, raw: String, conflicted: bool, os: Os) -> View {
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
                    let (shortcut, remove) = (shortcut.clone(), remove.clone());
                    println!("settings: key {:?} remove {remove}", shortcut.target());
                    edit(move |st| shortcut.remove_key(st, &remove));
                })
                .child(icon(Icon::Close, 10., TEXT_2)),
        )
}

fn add_button(s: State, shortcut: Shortcut) -> View {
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
        .on_press(move || s.recording.set(Some(shortcut.clone())))
        .child(text("+").text_size(px(BODY)).text_color(c(TEXT_2)))
}

/// Takes the keyboard while shown; the next key pressed becomes one of `shortcut`'s keys.
fn recorder(s: State, shortcut: Shortcut) -> View {
    let target = element_ref();
    let focused = stored(false);
    view()
        .element_ref(&target)
        .on_layout(move |_: &Bounds<Points>| {
            if !focused.replace(true) {
                target.focus();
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
        .on_key_down(move |e: &KeyEvent| record(s, &shortcut, e))
        .child(text("キーまたはマウスボタンを押してください…").text_size(px(SMALL)).text_color(c(TEXT)))
}

fn record(s: State, shortcut: &Shortcut, e: &KeyEvent) {
    if e.repeat {
        return;
    }
    let m = e.modifiers;
    let modifiers = Modifiers { control: m.ctrl, alt: m.alt, shift: m.shift, platform: m.cmd, function: false };
    match model::record_key(&e.key, &e.code, modifiers, Os::current()) {
        Recorded::Nothing => {}
        Recorded::Cancel => s.recording.set(None),
        Recorded::Key(raw) => add_key(s, shortcut, raw),
    }
}

fn add_key(s: State, shortcut: &Shortcut, raw: String) {
    println!("settings: key {:?} add {raw}", shortcut.target());
    s.recording.set(None);
    let shortcut = shortcut.clone();
    edit(move |st| shortcut.add_key(st, raw));
}
