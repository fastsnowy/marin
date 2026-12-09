//! The player's side of plugins: the panel drawer's frame (tabs, reload, close) around the panel
//! view that `views` places in its body, the plugin commands' shortcuts, and what the enrichers
//! add to the programme details.

use std::sync::Arc;

use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;

use super::{Listing, host};
use crate::icons::Icon;
use crate::kit::{icon_button, panel};
use crate::player::{Panel, Ui};
use crate::theme::{ACCENT, BORDER, CAPTION, FILL_ACTIVE, FILL_HOVER, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, c};

/// The listing now; empty without a host.
pub fn listing() -> Arc<Listing> {
    host().map(|h| h.listing()).unwrap_or_default()
}

/// The drawer of the enabled plugins' panels, one tab each; the panel shown runs in its own view
/// over the drawer's body while the drawer is open.
pub fn drawer(ui: Ui) -> AnyElement {
    let tabs = computed(move || ui.plugins.with(|l| l.panels()));
    let picked: Signal<Option<(String, String)>> = signal(None);
    let open = computed(move || ui.panel.get() == Panel::Plugins);
    let shown = computed(move || {
        let tabs = tabs.get();
        let want = picked.get();
        open.get().then(|| want.filter(|w| tabs.iter().any(|(p, id, _)| (p, id) == (&w.0, &w.1))).or_else(|| tabs.first().map(|(p, id, _)| (p.clone(), id.clone())))).flatten()
    });
    effect(move || match shown.get() {
        Some((plugin, panel)) => super::open_panel(plugin, panel),
        None => super::close_panel(),
    });
    when(
        move || open.get(),
        move || {
            let hover = ui.hover(|h| &mut h.program_info);
            let leave = hover.clone();
            let header = view()
                .flex_none()
                .flex_row()
                .h(px(52.))
                .px(px(10.))
                .gap(px(4.))
                .items_center()
                .border_b_1()
                .border_color(c(BORDER))
                .child(view().flex_1().flex_row().gap(px(4.)).overflow_hidden().child(dynamic(move || {
                    let on = shown.get();
                    tabs.get()
                        .into_iter()
                        .map(|(plugin, id, title)| {
                            let selected = on.as_ref() == Some(&(plugin.clone(), id.clone()));
                            tab(title, selected, move || picked.set(Some((plugin.clone(), id.clone()))))
                        })
                        .collect::<Vec<_>>()
                })))
                .child(icon_button(28., || Icon::Back, || false, super::reload_panel))
                .child(icon_button(28., || Icon::Close, || false, move || ui.panel.set(Panel::None)));
            let empty = when(
                move || tabs.with(Vec::is_empty),
                || view().p(px(16.)).child(text("パネルを持つプラグインが有効になっていません。設定の「プラグイン」で有効にできます。").text_size(px(SMALL)).text_color(c(TEXT_2))),
            );
            panel()
                .absolute()
                .top(px(64.))
                .right(px(12.))
                .bottom(px(88.))
                .w(px(340.))
                .on_mouse_enter(move |_: &MouseEvent| hover(true))
                .on_mouse_leave(move |_: &MouseEvent| leave(false))
                .on_press(|| {})
                .child(header)
                .child(view().flex_1().child(empty))
        },
    )
    .into_element()
}

fn tab(title: String, selected: bool, on_press: impl Fn() + 'static) -> View {
    view()
        .flex_none()
        .h(px(28.))
        .px(px(10.))
        .justify_center()
        .rounded(px(R_MD - 3.))
        .bg(c(if selected { FILL_ACTIVE } else { 0x00000000 }))
        .hover(|s| s.bg(c(FILL_HOVER)))
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(text(title).whitespace_nowrap().text_size(px(SMALL)).text_color(c(if selected { TEXT } else { TEXT_2 })))
}

/// Binds the enabled plugins' command shortcuts in the player window while the current owner
/// lives, as the player's own shortcuts are bound.
pub fn bind(ui: Ui) -> AnyElement {
    dynamic(move || {
        let listing = ui.plugins.get();
        let _keys = ui.read(|s| s.prefs.keys.clone()).get();
        let settings = crate::player::core().settings().settings.clone();
        let options = KeyOptions { when: When::NotEditing, over_focused: OverFocused::Pointer, ..KeyOptions::default() };
        for (keystroke, plugin, command) in super::player_bindings(&listing, &settings) {
            on_key_with(&keystroke, options, move |_| {
                println!("key: plugin {plugin}/{command}");
                if let Some(h) = host() {
                    h.run_command(&plugin, &command);
                }
            });
        }
        view()
    })
}

/// What the enrichers know of the programme playing, under the programme details.
pub fn enrichment(ui: Ui) -> AnyElement {
    let enrichment = computed(move || ui.plugins.with(|l| l.enrichment.clone()));
    dynamic(move || {
        let e = enrichment.get()?;
        let mut rows: Vec<(&'static str, String)> = Vec::new();
        rows.extend(e.work.map(|w| ("作品", w)));
        rows.extend(e.episode.map(|w| ("話数", w)));
        rows.extend(e.subtitle.map(|w| ("サブタイトル", w)));
        if !e.tags.is_empty() {
            rows.push(("タグ", e.tags.join("・")));
        }
        (!rows.is_empty()).then(|| {
            view()
                .gap(px(4.))
                .pt(px(4.))
                .child(text("プラグインによる情報").text_size(px(CAPTION)).text_color(c(ACCENT)))
                .child(
                    rows.into_iter()
                        .map(|(key, value)| {
                            view()
                                .flex_row()
                                .gap(px(10.))
                                .child(text(key).w(px(72.)).flex_none().text_size(px(CAPTION)).text_color(c(TEXT_3)))
                                .child(text(value).flex_1().min_w_0().text_size(px(SMALL)).text_color(c(TEXT)))
                        })
                        .collect::<Vec<_>>(),
                )
        })
    })
}
