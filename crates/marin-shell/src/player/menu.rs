//! The player's right-click menu: playback, the panels and windows the toolbar opens, and the
//! window toggles, each with its shortcut.

use marin_player_core::keymap::{Command as Key, Keystroke, Os};
use marin_player_core::player::Command;
use marin_player_core::timeshift::Goal;
use nsh_core::element::scroll;
use nsh_core::prelude::*;

use super::{Panel, Ui, core};
use crate::icons::{Icon, icon};
use crate::kit::panel;
use crate::present::Snapshot;
use crate::theme::{ACCENT, BORDER, FILL_HOVER, R_MD, SMALL, TEXT, TEXT_3, c};
use crate::windows;

const W: f32 = 232.;
const ROW_H: f32 = 28.;
const SEPARATOR_H: f32 = 9.;
const PAD: f32 = 6.;
/// The room the menu keeps from the window's edges.
const MARGIN: f32 = 8.;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Key(Key),
    Panel(Panel),
    Live,
    Fullscreen,
}

#[derive(Clone, Debug, PartialEq)]
enum Entry {
    Item { label: &'static str, act: Act, checked: bool },
    Separator,
}

/// What the menu lists for what plays now.
fn entries(s: &Snapshot) -> Vec<Entry> {
    let item = |label, act| Entry::Item { label, act, checked: false };
    let mut out = vec![item(if s.paused { "再生" } else { "一時停止" }, Act::Key(Key::TogglePause))];
    if s.live_source && !s.at_live {
        out.push(item("ライブに戻る", Act::Live));
    }
    out.push(Entry::Separator);
    if s.has_mirakurun {
        out.push(item("チャンネル", Act::Panel(Panel::Channels)));
        out.push(item("番組表", Act::Key(Key::OpenGuide)));
    }
    out.push(item("番組情報", Act::Key(Key::ToggleProgramInfo)));
    if !s.tracks.is_empty() {
        out.push(item("映像・音声・字幕", Act::Panel(Panel::Tracks)));
    }
    out.push(Entry::Separator);
    out.push(item("キャプチャ", Act::Key(Key::Capture)));
    out.push(item("今すぐキャプチャ", Act::Key(Key::QuickCapture)));
    out.push(item("今すぐコピー", Act::Key(Key::QuickCopy)));
    if s.live_source {
        out.push(item(if s.record_label.is_some() { "録画を停止" } else { "録画を開始" }, Act::Key(Key::ToggleRecording)));
    }
    out.push(Entry::Separator);
    out.push(item("ファイルを開く...", Act::Key(Key::OpenFile)));
    out.push(item("ライブラリ", Act::Key(Key::OpenLibrary)));
    out.push(Entry::Separator);
    out.push(Entry::Item { label: "最前面に固定", act: Act::Key(Key::ToggleAlwaysOnTop), checked: s.prefs.always_on_top });
    out.push(item("フルスクリーン", Act::Fullscreen));
    out.push(item("設定...", Act::Key(Key::OpenSettings)));
    out
}

fn height(entries: &[Entry]) -> f32 {
    2. * PAD + entries.iter().map(|e| if *e == Entry::Separator { SEPARATOR_H } else { ROW_H }).sum::<f32>()
}

/// The menu's height in a window `window_h` tall: its rows, capped to the room inside the margins.
fn capped_height(entries: &[Entry], window_h: f32) -> f32 {
    height(entries).min((window_h - 2. * MARGIN).max(ROW_H + 2. * PAD))
}

/// Where the menu's top-left corner goes for a click at `at` in a window of `window` size: at the
/// pointer, moved left or above it where it would run past the window's edges.
fn place(at: (f32, f32), size: (f32, f32), window: (f32, f32)) -> (f32, f32) {
    let x = if at.0 + size.0 > window.0 - MARGIN { at.0 - size.0 } else { at.0 };
    let y = if at.1 + size.1 > window.1 - MARGIN { at.1 - size.1 } else { at.1 };
    (x.min(window.0 - MARGIN - size.0).max(MARGIN), y.min(window.1 - MARGIN - size.1).max(MARGIN))
}

/// The label of the first key the settings give `key`, as the settings window shows it.
fn shortcut(s: &Snapshot, key: Key) -> Option<String> {
    let first = s.prefs.shortcuts.iter().find(|(k, _)| *k == key)?;
    Keystroke::parse(&first.1, Os::current()).map(|k| k.display(Os::current()))
}

impl Ui {
    fn act(self, act: Act) {
        self.menu.set(None);
        match act {
            Act::Key(key) => self.run(key),
            Act::Panel(panel) => self.toggle(panel),
            Act::Live => core().command(Command::SeekTimeshift(Goal::Live)),
            Act::Fullscreen => windows::toggle_fullscreen(super::KIND),
        }
    }
}

/// The menu while it is open; a press outside it closes it.
pub fn context_menu(ui: Ui) -> AnyElement {
    when(
        move || ui.menu.with(Option::is_some),
        move || {
            let (at, s) = (ui.menu.get_untracked().unwrap_or_default(), ui.snap.get_untracked());
            let list = entries(&s);
            let window = ui.size.get();
            let h = capped_height(&list, window.1);
            let (x, y) = place(at, (W, h), window);
            println!("menu: open at {:.0},{:.0}", at.0, at.1);
            let rows = list.into_iter().map(|e| match e {
                Entry::Separator => view().h(px(SEPARATOR_H)).justify_center().child(view().h(px(1.)).mx(px(4.)).bg(c(BORDER))).into_element(),
                Entry::Item { label, act, checked } => {
                    let keys = match act {
                        Act::Key(key) => shortcut(&s, key),
                        _ => None,
                    };
                    view()
                        .flex_row()
                        .h(px(ROW_H))
                        .px(px(8.))
                        .gap(px(6.))
                        .items_center()
                        .rounded(px(R_MD - 4.))
                        .hover(|st| st.bg(c(FILL_HOVER)))
                        .cursor(Cursor::Pointer)
                        .on_press(move || {
                            println!("menu: {label}");
                            ui.act(act);
                        })
                        .child(view().w(px(14.)).child(checked.then(|| icon(Icon::Check, 13., ACCENT))))
                        .child(text(label).flex_1().text_size(px(SMALL)).text_color(c(TEXT)))
                        .child(keys.map(|k| text(k).flex_none().text_size(px(SMALL)).text_color(c(TEXT_3))))
                        .into_element()
                }
            });
            view()
                .absolute()
                .inset_0()
                .on_press_down(move |_: &PressEvent| ui.menu.set(None))
                .on_context_menu(move |_: &ContextMenuEvent| ui.menu.set(None))
                .child(
                    panel()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(W))
                        .h(px(h))
                        .on_press_down(|_: &PressEvent| {})
                        .child(scroll().flex_1().child(view().p(px(PAD)).child(rows.collect::<Vec<_>>()))),
                )
        },
    )
    .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(s: &Snapshot) -> Vec<&'static str> {
        entries(s)
            .into_iter()
            .filter_map(|e| match e {
                Entry::Item { label, .. } => Some(label),
                Entry::Separator => None,
            })
            .collect()
    }

    #[test]
    fn the_menu_lists_what_the_source_can_do() {
        let file = Snapshot { paused: true, ..Snapshot::default() };
        let items = labels(&file);
        assert_eq!(items[0], "再生");
        assert!(items.contains(&"キャプチャ") && items.contains(&"今すぐキャプチャ") && items.contains(&"今すぐコピー") && items.contains(&"設定..."));
        assert!(!items.contains(&"録画を開始") && !items.contains(&"番組表") && !items.contains(&"ライブに戻る"));

        let behind = Snapshot { live_source: true, at_live: false, has_mirakurun: true, ..Snapshot::default() };
        let items = labels(&behind);
        assert_eq!(items[0], "一時停止");
        for want in ["ライブに戻る", "チャンネル", "番組表", "録画を開始"] {
            assert!(items.contains(&want), "{want} in {items:?}");
        }
    }

    #[test]
    fn the_menu_stays_inside_the_window() {
        let window = (800., 600.);
        assert_eq!(place((100., 100.), (232., 300.), window), (100., 100.));
        // Near the bottom-right corner it opens up and to the left of the pointer.
        assert_eq!(place((780., 560.), (232., 300.), window), (548., 260.));
        // Taller than the room above and below: pinned to the margin.
        assert_eq!(place((400., 300.), (232., 700.), window), (400., 8.));
    }

    #[test]
    fn the_menu_fits_a_minimum_size_window() {
        let s = Snapshot { live_source: true, at_live: false, has_mirakurun: true, tracks: Vec::new(), ..Snapshot::default() };
        let list = entries(&s);
        assert!(height(&list) > 270.);
        let h = capped_height(&list, 270.);
        assert_eq!(h, 270. - 2. * MARGIN);
        let (_, y) = place((240., 135.), (W, h), (480., 270.));
        assert!(y >= MARGIN && y + h <= 270. - MARGIN);
        assert_eq!(capped_height(&list, 2000.), height(&list));
    }
}
