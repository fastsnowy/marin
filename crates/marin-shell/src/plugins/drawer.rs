//! The player's side of plugins: the panel drawer's frame (tabs, reload, close) around the panel
//! view that `views` places in its body, the plugin commands' shortcuts, and what the enrichers
//! add to the programme details.

use std::sync::Arc;

use nsh_core::element::desktop::MenuItem;
use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;

use marin_plugins::api::Place;

use super::{Listing, host};
use crate::icons::Icon;
use crate::kit::{estimate_item_width, fit_indices, icon_button, overflow_button, panel, popup_at_press};
use crate::player::{Panel, Ui};
use crate::theme::{ACCENT, BORDER, CAPTION, FILL_ACTIVE, FILL_HOVER, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, c};

const DRAWER_TAB_AREA_W: f32 = 256.;
const MAX_TAB_W: f32 = 112.;
const TAB_GAP: f32 = 4.;
const OVERFLOW_BTN_W: f32 = 28.;

/// The listing now; empty without a host.
pub fn listing() -> Arc<Listing> {
    host().map(|h| h.listing()).unwrap_or_default()
}

/// A window's drawer of the enabled plugins' panels at its place, one tab each: the panel shown
/// runs in its own view over the drawer's body (`views`) while the drawer is open. A plugin's
/// `openPanel` / `closePanel` reaches it as the window's `panel` host event.
#[derive(Clone, Copy)]
pub struct Drawer {
    place: Place,
    tabs: Memo<Vec<(String, String, String)>>,
    picked: Signal<Option<(String, String)>>,
    shown: Memo<Option<(String, String)>>,
    /// The window component's owner. The tab overflow menu opens under it: one opened under the
    /// tab row would close when the row rebuilds.
    owner: Owner,
}

impl Drawer {
    /// In the window's component; `open` says whether the drawer is open and `set_open` opens or
    /// closes it.
    pub fn new(place: Place, listing: Signal<Arc<Listing>>, open: Memo<bool>, set_open: impl Fn(bool) + 'static) -> Drawer {
        let tabs = computed(move || listing.with(|l| l.panels(place)));
        let picked: Signal<Option<(String, String)>> = signal(None);
        let shown = computed(move || {
            let tabs = tabs.get();
            let want = picked.get();
            open.get().then(|| want.filter(|w| tabs.iter().any(|(p, id, _)| (p, id) == (&w.0, &w.1))).or_else(|| tabs.first().map(|(p, id, _)| (p.clone(), id.clone())))).flatten()
        });
        effect(move || match shown.get() {
            Some((plugin, panel)) => super::open_panel(place, plugin, panel),
            None => super::close_panel(place),
        });
        on_host_event("panel", move |e| {
            let (Some(plugin), Some(id)) = (e["plugin"].as_str(), e["id"].as_str()) else { return };
            let want = (plugin.to_owned(), id.to_owned());
            if e["open"].as_bool() == Some(true) {
                picked.set(Some(want));
                set_open(true);
            } else if shown.get_untracked().as_ref() == Some(&want) {
                set_open(false);
            }
        });
        Drawer { place, tabs, picked, shown, owner: Owner::current() }
    }

    /// The header: a tab per panel, an overflow menu when tabs do not fit, reload and close.
    pub fn header(self, on_close: impl Fn() + 'static) -> View {
        let Drawer { place, tabs, picked, shown, owner } = self;
        let area_w = signal(DRAWER_TAB_AREA_W);
        view()
            .flex_none()
            .flex_row()
            .h(px(52.))
            .px(px(10.))
            .gap(px(4.))
            .items_center()
            .border_b_1()
            .border_color(c(BORDER))
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .flex_row()
                    .items_center()
                    .gap(px(TAB_GAP))
                    .overflow_hidden()
                    .on_layout(move |b: &Bounds<Points>| {
                        let w = b.size.width.0;
                        if w > 1. && (w - area_w.get_untracked()).abs() > 0.5 {
                            area_w.set(w);
                        }
                    })
                    .child(dynamic(move || {
                        let on = shown.get();
                        let list = tabs.get();
                        let (visible, overflow) = layout_tabs(&list, on.as_ref(), area_w.get());
                        let mut children: Vec<AnyElement> = visible
                            .into_iter()
                            .map(|idx| {
                                let (plugin, id, title) = list[idx].clone();
                                let selected = on.as_ref() == Some(&(plugin.clone(), id.clone()));
                                tab(display_title(&title, &plugin), selected, move || picked.set(Some((plugin.clone(), id.clone()))))
                                    .into_element()
                            })
                            .collect();
                        if overflow {
                            let menu_tabs = list;
                            let menu_on = on;
                            children.push(
                                overflow_button(OVERFLOW_BTN_W, false, move |e| {
                                    let items = overflow_menu_items(&menu_tabs, menu_on.as_ref(), picked);
                                    owner.run(|| popup_at_press(items, e, OVERFLOW_BTN_W));
                                })
                                .into_element(),
                            );
                        }
                        children
                    })),
            )
            .child(icon_button(28., || Icon::Back, || false, move || super::reload_panel(place)))
            .child(icon_button(28., || Icon::Close, || false, on_close))
    }

    /// What the body shows under the panel's view: a hint while no panel is there.
    pub fn body(self) -> View {
        let tabs = self.tabs;
        view().flex_1().child(when(
            move || tabs.with(Vec::is_empty),
            || view().p(px(16.)).child(text("パネルを持つプラグインが有効になっていません。設定の「プラグイン」で有効にできます。").text_size(px(SMALL)).text_color(c(TEXT_2))),
        ))
    }
}

/// Sends plugin `plugin`'s `openPanel(id)` (`open`) or `closePanel(id)` to the window its panel
/// is placed in.
pub fn request(manifest: &marin_plugins::Manifest, plugin: String, id: String, open: bool) {
    let Some(place) = manifest.panels.iter().find(|p| p.id == id).map(|p| p.place) else { return };
    println!("plugins: {} panel {plugin}/{id} in {place:?}", if open { "open" } else { "close" });
    let kind = super::views::kind(place);
    crate::windows::on_main(move || {
        if let Some(view) = crate::windows::view_of(kind) {
            let _ = view.host().send("panel", serde_json::json!({ "plugin": plugin, "id": id, "open": open }));
        }
    });
}

/// The player's drawer, floating over the video's right side.
pub fn drawer(ui: Ui) -> AnyElement {
    let open = computed(move || ui.panel.get() == Panel::Plugins);
    let drawer = Drawer::new(Place::Player, ui.plugins, open, move |on| {
        if on {
            ui.panel.set(Panel::Plugins);
        } else if ui.panel.get_untracked() == Panel::Plugins {
            ui.panel.set(Panel::None);
        }
    });
    when(
        move || open.get(),
        move || {
            let hover = ui.hover(|h| &mut h.plugin_panel);
            let (leave, unmounted) = (hover.clone(), hover.clone());
            // Closing it under the pointer (× or Esc) sends no mouse-leave.
            cleanup(move || unmounted(false));
            panel()
                .absolute()
                .top(px(64.))
                .right(px(12.))
                .bottom(px(88.))
                .w(px(340.))
                .on_mouse_enter(move |_: &MouseEvent| hover(true))
                .on_mouse_leave(move |_: &MouseEvent| leave(false))
                .on_press(|| {})
                .child(drawer.header(move || ui.panel.set(Panel::None)))
                .child(drawer.body())
        },
    )
    .into_element()
}

fn display_title(title: &str, plugin: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() { plugin.to_owned() } else { trimmed.to_owned() }
}

fn layout_tabs(tabs: &[(String, String, String)], selected: Option<&(String, String)>, area_w: f32) -> (Vec<usize>, bool) {
    let widths: Vec<f32> = tabs
        .iter()
        .map(|(plugin, _, title)| estimate_item_width(&display_title(title, plugin), SMALL, 10., MAX_TAB_W))
        .collect();
    let sel_idx = selected.and_then(|(sp, si)| tabs.iter().position(|(p, id, _)| p == sp && id == si));
    fit_indices(&widths, area_w, TAB_GAP, OVERFLOW_BTN_W, sel_idx)
}

fn overflow_menu_items(
    tabs: &[(String, String, String)],
    selected: Option<&(String, String)>,
    picked: Signal<Option<(String, String)>>,
) -> Vec<MenuItem> {
    tabs.iter()
        .map(|(plugin, id, title)| {
            let shown = display_title(title, plugin);
            let dup = tabs.iter().filter(|(op, _, ot)| display_title(ot, op) == shown).count() > 1;
            let label = if dup { format!("{shown} ({plugin})") } else { shown };
            let is_selected = selected == Some(&(plugin.clone(), id.clone()));
            let (plugin, id) = (plugin.clone(), id.clone());
            MenuItem::new(label).checked(is_selected).on_select(move || picked.set(Some((plugin.clone(), id.clone()))))
        })
        .collect()
}

fn tab(title: String, selected: bool, on_press: impl Fn() + 'static) -> View {
    view()
        .flex_none()
        .max_w(px(MAX_TAB_W))
        .overflow_hidden()
        .h(px(28.))
        .px(px(10.))
        .justify_center()
        .rounded(px(R_MD - 3.))
        .bg(c(if selected { FILL_ACTIVE } else { 0x00000000 }))
        .hover(|s| s.bg(c(FILL_HOVER)))
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(text(title).min_w_0().whitespace_nowrap().truncate().text_size(px(SMALL)).text_color(c(if selected { TEXT } else { TEXT_2 })))
}

/// Binds the enabled plugins' command shortcuts in the player window while the current owner
/// lives, as the player's own shortcuts are bound.
pub fn bind(ui: Ui) -> AnyElement {
    // Shortcut edits reach the window as `core` events without changing the snapshot.
    let overrides = move || crate::player::core().settings().settings.plugin_command_keys.clone();
    let keys = signal(overrides());
    on_host_event("core", move |_| keys.set(overrides()));
    dynamic(move || {
        let listing = ui.plugins.get();
        keys.with(|_| ());
        let settings = crate::player::core().settings().settings.clone();
        let options = KeyOptions { when: When::NotEditing, over_focused: OverFocused::Pointer, ..KeyOptions::default() };
        for (keystroke, plugin, command) in super::player_bindings(&listing, &settings) {
            if !crate::keys::is_mouse(&keystroke) {
                on_key_with(&keystroke, options, move |_| run_command(&plugin, &command));
            }
        }
        view()
    })
}

/// Runs the plugin command a mouse button released in the player is bound to, if any.
pub fn mouse_up(ui: Ui, e: &MouseEvent) {
    let settings = crate::player::core().settings().settings.clone();
    let bindings: Vec<_> = ui.plugins.with_untracked(|l| super::player_bindings(l, &settings)).into_iter().map(|(k, plugin, command)| (k, (plugin, command))).collect();
    if let Some((plugin, command)) = crate::keys::mouse_up(&bindings, e) {
        run_command(&plugin, &command);
    }
}

fn run_command(plugin: &str, command: &str) {
    println!("key: plugin {plugin}/{command}");
    if let Some(h) = host() {
        h.run_command(plugin, command);
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_tabs_keeps_selected_rear_tab_visible_and_caps_long_titles() {
        let tabs: Vec<(String, String, String)> = (0..20)
            .map(|i| (format!("dev.example.p{i}"), "main".into(), format!("とても長いプラグインパネルタイトル_{i}_あいうえおかきくけこ")))
            .collect();
        let selected = ("dev.example.p19".to_owned(), "main".to_owned());
        let (vis, overflow) = layout_tabs(&tabs, Some(&selected), DRAWER_TAB_AREA_W);
        assert!(overflow);
        assert!(vis.contains(&19), "selected rear tab must remain visible: {vis:?}");
        let used: f32 = vis.len() as f32 * MAX_TAB_W + TAB_GAP * vis.len() as f32 + OVERFLOW_BTN_W;
        assert!(used <= DRAWER_TAB_AREA_W + 1., "tabs + overflow button must fit: {used}");
    }

    #[test]
    fn layout_tabs_handles_100_tabs_and_blank_titles() {
        let tabs: Vec<(String, String, String)> = (0..100)
            .map(|i| (format!("dev.example.p{i}"), "main".into(), if i == 50 { "   ".into() } else { format!("Tab {i}") }))
            .collect();
        let selected = ("dev.example.p50".to_owned(), "main".to_owned());
        let (vis, overflow) = layout_tabs(&tabs, Some(&selected), DRAWER_TAB_AREA_W);
        assert!(overflow);
        assert!(vis.contains(&50));
        assert_eq!(display_title("   ", "dev.example.p50"), "dev.example.p50");
    }
}
