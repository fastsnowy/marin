//! The hover bars: the top bar with what plays, and the bottom bar with the seek bar, playback,
//! volume and the buttons that open panels and windows. They fade with `model::Chrome`.

use marin_player_core::keymap::Command as Key;
use marin_player_core::playback::clock_label;
use marin_player_core::player::Command;
use marin_player_core::state::ToolbarItem;
use marin_player_core::timeshift::Goal;
use std::cell::Cell;
use std::rc::Rc;

use nsh_core::element::desktop::MenuItem;
use nsh_core::prelude::*;

use super::{Panel, Ui, core, open_file};
use crate::icons::{Icon, icon};
use crate::kit::{capped_button, estimate_item_width, estimate_text_width, fit_indices, icon_button, overflow_button, slider};
use crate::theme::{ACCENT, ACCENT_SOFT, BAR, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, LIVE, SMALL, TEXT, TEXT_2, TEXT_3, WARN, c};
use crate::windows;

/// Left padding that clears the traffic lights on macOS.
const LEADING: f32 = if cfg!(target_os = "macos") { 78. } else { 16. };
const CM_SPAN: u32 = (WARN & 0xFFFFFF00) | 0x59;
const MAX_PLUGIN_BTN_W: f32 = 128.;
const RIGHT_MIN_W: f32 = 148.;
const TOOLBAR_ICON_W: f32 = 32.;
const CAPTURE_SPLIT_W: f32 = 50.;
const CONTROL_GAP: f32 = 4.;

pub fn bars(ui: Ui) -> AnyElement {
    when(
        move || ui.opacity.get() > 0.01,
        move || {
            view()
                .absolute()
                .inset_0()
                .justify_between()
                .pointer_events(PointerEvents::BoxNone)
                .opacity(move || ui.opacity.get())
                .child(top_bar(ui))
                .child(bottom_bar(ui))
        },
    )
    .into_element()
}

fn top_bar(ui: Ui) -> View {
    let title = ui.read(|s| s.title.clone());
    let subtitle = ui.read(|s| s.subtitle.clone());
    let logo = ui.read(|s| s.logo.clone());
    let record = ui.read(|s| s.record_label.clone());
    let status = ui.read(|s| s.status.clone());
    let hover = ui.hover(|h| &mut h.top);
    let leave = hover.clone();
    windows::moves_window(view(), super::KIND)
        .flex_none()
        .flex_row()
        .h(px(56.))
        .pl(px(LEADING))
        .pr(px(16.))
        .gap(px(12.))
        .items_center()
        .bg(c(0x0B0C10CC))
        .border_b_1()
        .border_color(c(0xFFFFFF0D))
        .on_mouse_enter(move |_: &MouseEvent| hover(true))
        .on_mouse_leave(move |_: &MouseEvent| leave(false))
        .child(dynamic(move || logo.get().map(|uri| crate::kit::logo_box(uri, 36., 22.))))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .justify_center()
                .child(text(move || title.get()).truncate().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
                .child(text(move || subtitle.get()).truncate().text_size(px(SMALL)).text_color(c(TEXT_2))),
        )
        .child(when(
            move || record.with(Option::is_some),
            move || {
                view()
                    .flex_row()
                    .flex_none()
                    .h(px(28.))
                    .px(px(12.))
                    .gap(px(8.))
                    .items_center()
                    .rounded_full()
                    .bg(c(0x16171CE6))
                    .border_1()
                    .border_color(c(0xFFFFFF1A))
                    .cursor(Cursor::Pointer)
                    .on_press(|| core().command(Command::ToggleRecording { series_hint: crate::plugins::recording_series() }))
                    .child(view().w(px(8.)).h(px(8.)).rounded_full().bg(c(LIVE)))
                    .child(text(move || record.get().unwrap_or_default()).text_size(px(SMALL)).text_color(c(TEXT)))
            },
        ))
        .child(when(
            move || status.with(Option::is_some),
            move || {
                view()
                    .flex_none()
                    .max_w(px(180.))
                    .overflow_hidden()
                    .px(px(10.))
                    .py(px(4.))
                    .rounded_full()
                    .bg(c(FILL))
                    .child(text(move || status.get().unwrap_or_default()).max_w(px(160.)).min_w_0().whitespace_nowrap().truncate().text_size(px(CAPTION)).text_color(c(TEXT_2)))
            },
        ))
        .children(windows::window_buttons(super::KIND))
}

fn bottom_bar(ui: Ui) -> View {
    let hover = ui.hover(|h| &mut h.bottom);
    let leave = hover.clone();
    let inner_w = computed(move || {
        let w = ui.size.get().0;
        if w > 1. { (w - 32.).max(0.) } else { 1088. }
    });
    let chapters = ui.read(|s| s.has_chapters);
    let has_time = ui.read(|s| s.position_ms.is_some());
    // Digits read as `0` so the width estimate does not change every second while behind live.
    let live = ui.read(|s| s.live_source.then(|| s.live_label.chars().map(|ch| if ch.is_ascii_digit() { '0' } else { ch }).collect::<String>()));
    let cm = ui.read(|s| s.has_commercials);
    let left_spec = computed(move || live.with(|l| compute_left_spec(inner_w.get(), chapters.get(), has_time.get(), l.as_deref(), cm.get())));
    view()
        .flex_none()
        .px(px(16.))
        .pt(px(8.))
        .pb(px(12.))
        .gap(px(6.))
        .bg(c(BAR))
        .border_t_1()
        .border_color(c(0xFFFFFF0D))
        .on_mouse_enter(move |_: &MouseEvent| hover(true))
        .on_mouse_leave(move |_: &MouseEvent| leave(false))
        .on_press(|| {})
        .child(seek_bar(ui))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(left_controls(ui, left_spec))
                .child(right_controls(ui, inner_w, left_spec)),
        )
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct LeftSpec {
    show_chapters: bool,
    show_time: bool,
    show_live: bool,
    show_cm: bool,
    slider_w: f32,
    estimated_w: f32,
}

/// Width of the live pill showing `label`, with the gap before it.
fn live_pill_w(label: &str) -> f32 {
    // Padding (20) + dot (7) + gap (6) + label + control gap (4), at least the "LIVE" slot.
    (37. + estimate_text_width(label, CAPTION)).max(76.)
}

/// `live_label` is the live pill's label for a live source, `None` otherwise.
fn compute_left_spec(inner_w: f32, has_chapters: bool, has_time: bool, live_label: Option<&str>, has_cm: bool) -> LeftSpec {
    // Base: Play (34) + Seek x2 (60) + Spacer (6) + Mute (30) + gaps (16) = ~150pt.
    let base_w = 150.0_f32;
    let budget = (inner_w - RIGHT_MIN_W - 8.).max(base_w);
    let mut used = base_w;

    let mut show_time = false;
    if has_time && used + 116. <= budget {
        show_time = true;
        used += 116.;
    }
    let mut show_live = false;
    if let Some(w) = live_label.map(live_pill_w)
        && used + w <= budget
    {
        show_live = true;
        used += w;
    }
    let slider_w = if used + 80. <= budget {
        used += 80.;
        76.
    } else if used + 52. <= budget {
        used += 52.;
        48.
    } else {
        0.
    };
    let mut show_cm = false;
    if has_cm && used + 92. <= budget {
        show_cm = true;
        used += 92.;
    }
    let mut show_chapters = false;
    if has_chapters && used + 68. <= budget {
        show_chapters = true;
        used += 68.;
    }
    LeftSpec { show_chapters, show_time, show_live, show_cm, slider_w, estimated_w: used }
}

fn seek_bar(ui: Ui) -> AnyElement {
    let seek = ui.read(|s| s.seek.clone());
    let marks = ui.read(|s| s.seek.as_ref().map(|k| (k.commercials.clone(), k.ticks.clone())).unwrap_or_default());
    let oldest = computed(move || seek.with(|s| s.as_ref().map_or(0.0, |s| s.oldest)));
    let at = computed(move || ui.scrub.get().unwrap_or_else(|| seek.with(|s| s.as_ref().map_or(0.0, |s| s.at))));
    when(
        move || seek.with(Option::is_some),
        move || {
            let width = signal(1.0f32);
            let frac = move |e: &ResponderEvent| (e.location.x.0 / width.get_untracked().max(1.0)).clamp(0.0, 1.0);
            let held = Rc::new(Cell::new(false));
            let (grant, release, terminate) = (held.clone(), held.clone(), held.clone());
            let cancel = move || {
                ui.dragging.set(false);
                ui.scrub.set(None);
            };
            // Unmounted mid-drag (the seek range went away): no release follows.
            cleanup(move || {
                if held.get() {
                    cancel();
                }
            });
            view()
                .h(px(18.))
                .justify_center()
                .cursor(Cursor::Pointer)
                .on_layout(move |b: &Bounds<Points>| width.set(b.size.width.0))
                .pointer_events(PointerEvents::BoxOnly)
                .claim_touches(TouchClaim::on_start())
                .keep_touches(true)
                .on_responder_grant(move |e: &ResponderEvent| {
                    grant.set(true);
                    ui.dragging.set(true);
                    ui.scrub.set(Some(frac(e)));
                })
                .on_responder_move(move |e: &ResponderEvent| ui.scrub.set(Some(frac(e))))
                .on_responder_terminate(move |_: &ResponderEvent| {
                    terminate.set(false);
                    cancel();
                })
                .on_responder_release(move |_: &ResponderEvent| {
                    release.set(false);
                    ui.dragging.set(false);
                    if let Some(f) = ui.scrub.get_untracked() {
                        ui.scrub.set(None);
                        println!("seek: drag to {f:.3}");
                        core().command(Command::SeekFraction(f));
                    }
                })
                .child(
                    view()
                        .h(px(4.))
                        .w_full()
                        .rounded_full()
                        .bg(c(0xFFFFFF20))
                        .child(
                            view()
                                .absolute()
                                .top(px(0.))
                                .bottom(px(0.))
                                .right(px(0.))
                                .rounded_full()
                                .bg(c(0xFFFFFF38))
                                .style_with(move |s| s.left(relative(oldest.get()))),
                        )
                        .child(dynamic(move || {
                            marks.with(|(cms, ticks)| {
                                let cms = cms.iter().map(|&(a, b)| {
                                    view().absolute().top(px(0.)).bottom(px(0.)).bg(c(CM_SPAN)).style_with(move |s| s.left(relative(a)).w(relative((b - a).max(0.0))))
                                });
                                let ticks = ticks.iter().map(|&t| {
                                    view().absolute().top(px(-3.)).bottom(px(-3.)).w(px(2.)).rounded_full().bg(c(0xFFFFFFE6)).style_with(move |s| s.left(relative(t)))
                                });
                                cms.chain(ticks).collect::<Vec<_>>()
                            })
                        }))
                        .child(
                            view()
                                .absolute()
                                .top(px(0.))
                                .bottom(px(0.))
                                .rounded_full()
                                .bg(c(ACCENT))
                                .style_with(move |s| s.left(relative(oldest.get())).w(relative((at.get() - oldest.get()).max(0.0)))),
                        )
                        .child(
                            view()
                                .absolute()
                                .top(px(-4.))
                                .w(px(12.))
                                .h(px(12.))
                                .rounded_full()
                                .bg(c(0xFFFFFFFF))
                                .translate_x(relative(-0.5))
                                .style_with(move |s| s.left(relative(at.get()))),
                        ),
                )
        },
    )
    .into_element()
}

fn left_controls(ui: Ui, spec: Memo<LeftSpec>) -> View {
    let paused = ui.read(|s| s.paused);
    let position = ui.read(|s| s.position_ms);
    let at_live = ui.read(|s| s.at_live);
    let live_label = ui.read(|s| s.live_label.clone());
    let auto_skip = ui.read(|s| s.prefs.auto_skip_cm);
    let level = ui.read(|s| s.prefs.level());
    let step = ui.read(|s| s.prefs.seek_step);
    let time = computed(move || {
        position.get().map(|(pos, duration)| {
            let shown = ui.scrub.get().map_or(pos, |f| (f64::from(f) * duration as f64) as u64);
            format!("{} / {}", clock_label(shown), clock_label(duration))
        })
    });
    let chapter_button = move |glyph: Icon, forward: bool| {
        when(
            move || spec.get().show_chapters,
            move || icon_button(30., move || glyph, || false, move || core().command(Command::JumpChapter { forward })),
        )
    };
    view()
        .flex_row()
        .min_w_0()
        .overflow_hidden()
        .items_center()
        .gap(px(4.))
        .child(icon_button(34., move || if paused.get() { Icon::Play } else { Icon::Pause }, || false, move || ui.run(Key::TogglePause)))
        .child(chapter_button(Icon::ChevronsLeft, false))
        .child(icon_button(30., || Icon::Back, || false, move || core().command(Command::SeekRelative(-step.get_untracked()))))
        .child(icon_button(30., || Icon::Forward, || false, move || core().command(Command::SeekRelative(step.get_untracked()))))
        .child(chapter_button(Icon::ChevronsRight, true))
        .child(when(
            move || spec.get().show_time && time.with(Option::is_some),
            move || text(move || time.get().unwrap_or_default()).min_w_0().truncate().px(px(6.)).text_size(px(CAPTION)).text_color(c(TEXT_2)),
        ))
        .child(when(
            move || spec.get().show_live,
            move || {
                pill(move || at_live.get(), LIVE, 0xFF453A2E, move || live_label.get(), || core().command(Command::SeekTimeshift(Goal::Live)))
            },
        ))
        .child(when(
            move || spec.get().show_cm,
            move || {
                pill(move || auto_skip.get(), ACCENT, ACCENT_SOFT, || "CMスキップ".to_owned(), || {
                    core().command(Command::ResetAutoCmSkip);
                    core().edit(true, |s| s.auto_skip_cm = !s.auto_skip_cm);
                })
            },
        ))
        .child(view().w(px(6.)))
        .child(icon_button(
            30.,
            move || match level.get() {
                l if l <= 0.001 => Icon::Muted,
                l if l < 0.5 => Icon::VolumeLow,
                _ => Icon::Volume,
            },
            || false,
            || core().edit(true, |s| s.muted = !s.muted),
        ))
        .child(dynamic(move || {
            let w = spec.get().slider_w;
            let held = Rc::new(Cell::new(false));
            let (drag, done) = (held.clone(), held.clone());
            // Unmounted mid-drag (the window narrowed): no release follows.
            cleanup(move || {
                if held.get() {
                    ui.dragging.set(false);
                }
            });
            (w > 0.).then(|| {
                slider(
                    move || level.get(),
                    move |f| {
                        drag.set(true);
                        ui.dragging.set(true);
                        core().edit(false, move |s| {
                            s.volume = f;
                            s.muted = f <= 0.001;
                        });
                    },
                    move || {
                        done.set(false);
                        ui.dragging.set(false);
                        println!("volume: set {:.2}", level.get_untracked());
                        core().send(crate::core::Msg::SaveSettings);
                    },
                )
                .w(px(w))
            })
        }))
}

/// A rounded toggle with a dot: `on` draws it in `color` over `bg`.
fn pill(
    on: impl Fn() -> bool + Copy + 'static,
    color: u32,
    bg: u32,
    label: impl Fn() -> String + 'static,
    on_press: impl Fn() + 'static,
) -> View {
    view()
        .flex_row()
        .flex_none()
        .h(px(26.))
        .px(px(10.))
        .gap(px(6.))
        .items_center()
        .rounded_full()
        .bg(move || c(if on() { bg } else { FILL }))
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(view().w(px(7.)).h(px(7.)).rounded_full().bg(move || c(if on() { color } else { TEXT_3 })))
        .child(text(label).text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(move || c(if on() { TEXT } else { TEXT_2 })))
}

fn right_controls(ui: Ui, inner_w: Memo<f32>, left_spec: Memo<LeftSpec>) -> View {
    let toolbar = ui.read(|s| s.prefs.toolbar.clone());
    let has_tracks = ui.read(|s| !s.tracks.is_empty());
    let has_mirakurun = ui.read(|s| s.has_mirakurun);
    let live_source = ui.read(|s| s.live_source);
    let recording = ui.read(|s| s.record_label.is_some());
    let on_top = ui.read(|s| s.prefs.always_on_top);
    let plugins = computed(move || plugin_snapshot(ui));
    view()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(CONTROL_GAP))
        .child(dynamic(move || {
            let budget = (inner_w.get() - left_spec.get().estimated_w - 8.).max(68.);
            let items = toolbar.get();
            let active_builtin = |item: ToolbarItem| match item {
                ToolbarItem::Tracks => has_tracks.get(),
                ToolbarItem::Channels | ToolbarItem::Guide => has_mirakurun.get(),
                ToolbarItem::Record => live_source.get(),
                ToolbarItem::Plugins => false,
                _ => true,
            };
            let (has_panels, plugin_btns) = if items.contains(&ToolbarItem::Plugins) { plugins.get() } else { (false, Vec::new()) };
            let show_plugins = has_panels || !plugin_btns.is_empty();

            // Count fixed-width built-in control slots (32pt icons + 50pt capture split button).
            let mut slot_items: Vec<ToolbarItem> = Vec::new();
            let mut has_fullscreen = false;
            for &item in &items {
                if item == ToolbarItem::Fullscreen {
                    has_fullscreen = true;
                } else if item == ToolbarItem::Plugins {
                    if show_plugins {
                        slot_items.push(item);
                    }
                } else if active_builtin(item) {
                    slot_items.push(item);
                }
            }

            let icon_slots = slot_items
                .iter()
                .filter(|&&it| it != ToolbarItem::Plugins || has_panels)
                .count()
                + usize::from(has_fullscreen);
            let icons_w = if icon_slots == 0 {
                0.
            } else {
                let builtin_w: f32 = slot_items
                    .iter()
                    .filter(|&&it| it != ToolbarItem::Plugins || has_panels)
                    .map(|&it| toolbar_item_width(it))
                    .sum::<f32>()
                    + if has_fullscreen { TOOLBAR_ICON_W } else { 0. };
                builtin_w + (icon_slots - 1) as f32 * CONTROL_GAP
            };
            let plugin_budget = if !plugin_btns.is_empty() {
                let extra_gap = if icon_slots > 0 { CONTROL_GAP } else { 0. };
                (budget - icons_w - extra_gap).max(0.)
            } else {
                0.
            };
            let plugin_widths: Vec<f32> = plugin_btns
                .iter()
                .map(|(_, label)| estimate_item_width(label, BODY, 14., MAX_PLUGIN_BTN_W))
                .collect();
            let (vis_plugins, plugins_overflow) = fit_indices(&plugin_widths, plugin_budget, CONTROL_GAP, TOOLBAR_ICON_W, None);
            let plugin_needs_overflow_btn = plugins_overflow && plugin_budget >= TOOLBAR_ICON_W;

            // Built-in slots fit as long as icons_w <= budget AND either no plugin buttons need a
            // separate `…` icon or plugin_budget already had room for it.
            let icons_fit = icons_w <= budget && (!plugins_overflow || plugin_needs_overflow_btn);
            if icons_fit {
                let mut out = Vec::new();
                for &item in &items {
                    if item == ToolbarItem::Plugins {
                        if has_panels {
                            out.push(plugin_drawer_button(ui));
                        }
                        if !plugin_btns.is_empty() {
                            out.extend(render_plugin_buttons(ui, &plugin_btns, &vis_plugins, plugin_needs_overflow_btn));
                        }
                    } else if item == ToolbarItem::Fullscreen || active_builtin(item) {
                        out.push(builtin_control(ui, item, recording, on_top));
                    }
                }
                return out;
            }

            // Narrow width: keep Fullscreen pinned at the right end (when enabled) and fold any
            // overflowing built-in items and all plugin buttons into a single `…` menu.
            let pinned_fs_w = if has_fullscreen { TOOLBAR_ICON_W + CONTROL_GAP } else { 0. };
            let non_fs_budget = (budget - pinned_fs_w).max(0.);
            let slot_widths: Vec<f32> = slot_items
                .iter()
                .filter(|&&it| it != ToolbarItem::Plugins || has_panels)
                .map(|&it| toolbar_item_width(it))
                .collect();
            let icon_slots_list: Vec<ToolbarItem> = slot_items
                .iter()
                .copied()
                .filter(|&it| it != ToolbarItem::Plugins || has_panels)
                .collect();
            let (vis_slots, _) = fit_indices(&slot_widths, non_fs_budget, CONTROL_GAP, TOOLBAR_ICON_W, None);
            let mut out: Vec<AnyElement> = vis_slots
                .iter()
                .map(|&idx| {
                    let item = icon_slots_list[idx];
                    if item == ToolbarItem::Plugins {
                        plugin_drawer_button(ui)
                    } else {
                        builtin_control(ui, item, recording, on_top)
                    }
                })
                .collect();

            let hidden_builtins: Vec<ToolbarItem> = icon_slots_list
                .iter()
                .enumerate()
                .filter(|(idx, _)| !vis_slots.contains(idx))
                .map(|(_, &item)| item)
                .collect();
            let has_menu = !hidden_builtins.is_empty() || !plugin_btns.is_empty();
            if has_menu {
                let buttons_for_menu = plugin_btns.clone();
                out.push(
                    overflow_button(TOOLBAR_ICON_W, false, move |e| {
                        let (rec, top, panel_now) = (recording.get_untracked(), on_top.get_untracked(), ui.panel.get_untracked());
                        let mut menu = Vec::new();
                        for &item in &hidden_builtins {
                            menu.push(builtin_menu_item(ui, item, panel_now, rec, top));
                        }
                        if !hidden_builtins.is_empty() && !buttons_for_menu.is_empty() {
                            menu.push(MenuItem::separator());
                        }
                        append_plugin_menu_items(&mut menu, &buttons_for_menu);
                        ui.popup_at_press(menu, e, TOOLBAR_ICON_W);
                    })
                    .into_element(),
                );
            }
            if has_fullscreen {
                out.push(builtin_control(ui, ToolbarItem::Fullscreen, recording, on_top));
            }
            out
        }))
}

fn toolbar_item_width(item: ToolbarItem) -> f32 {
    match item {
        ToolbarItem::Capture => CAPTURE_SPLIT_W,
        _ => TOOLBAR_ICON_W,
    }
}

fn capture_menu_items(ui: Ui) -> Vec<MenuItem> {
    vec![
        MenuItem::new("キャプチャ（タイムライン）").on_select(move || ui.run(Key::Capture)),
        MenuItem::new("今すぐキャプチャ").on_select(move || ui.run(Key::QuickCapture)),
        MenuItem::new("今すぐコピー").on_select(move || ui.run(Key::QuickCopy)),
    ]
}

fn capture_split_button(ui: Ui) -> View {
    view()
        .flex_none()
        .flex_row()
        .w(px(CAPTURE_SPLIT_W))
        .h(px(TOOLBAR_ICON_W))
        .rounded_full()
        .bg(c(FILL))
        .border_1()
        .border_color(c(BORDER))
        .overflow_hidden()
        .items_center()
        .on_context_menu(move |e: &ContextMenuEvent| {
            ui.popup_menu_at(capture_menu_items(ui), e.page_position);
        })
        .child(
            view()
                .w(px(29.))
                .h_full()
                .pl(px(2.))
                .items_center()
                .justify_center()
                .hover(|s| s.bg(c(FILL_HOVER)))
                .active(|s| s.bg(c(FILL_ACTIVE)))
                .cursor(Cursor::Pointer)
                .on_press(move || ui.run(Key::Capture))
                .child(icon(Icon::Camera, 16., TEXT)),
        )
        .child(view().w(px(1.)).h(px(16.)).bg(c(BORDER)))
        .child(
            view()
                .w(px(18.))
                .h_full()
                .pr(px(2.))
                .items_center()
                .justify_center()
                .hover(|s| s.bg(c(FILL_HOVER)))
                .active(|s| s.bg(c(FILL_ACTIVE)))
                .cursor(Cursor::Pointer)
                .on_press(move |e: &PressEvent| ui.popup_at_press(capture_menu_items(ui), e, TOOLBAR_ICON_W))
                .child(icon(Icon::ChevronDown, 11., TEXT_2)),
        )
}

fn builtin_control(ui: Ui, item: ToolbarItem, recording: Memo<bool>, on_top: Memo<bool>) -> AnyElement {
    let panel = ui.panel;
    match item {
        ToolbarItem::Tracks => icon_button(32., || Icon::Sliders, move || panel.get() == Panel::Tracks, move || ui.toggle(Panel::Tracks)).into_element(),
        ToolbarItem::Channels => icon_button(32., || Icon::Channels, move || panel.get() == Panel::Channels, move || ui.toggle(Panel::Channels)).into_element(),
        ToolbarItem::Guide => icon_button(32., || Icon::Guide, || false, move || ui.run(Key::OpenGuide)).into_element(),
        ToolbarItem::Library => icon_button(32., || Icon::Storage, || false, move || ui.run(Key::OpenLibrary)).into_element(),
        ToolbarItem::OpenFile => icon_button(32., || Icon::FolderOpen, || false, open_file).into_element(),
        ToolbarItem::Info => icon_button(32., || Icon::Info, move || panel.get() == Panel::Info, move || ui.toggle(Panel::Info)).into_element(),
        ToolbarItem::Plugins => plugin_drawer_button(ui),
        ToolbarItem::Record => icon_button(
            32.,
            move || if recording.get() { Icon::Square } else { Icon::Record },
            move || recording.get(),
            move || ui.run(Key::ToggleRecording),
        )
        .into_element(),
        ToolbarItem::Capture => capture_split_button(ui).into_element(),
        ToolbarItem::Settings => icon_button(32., || Icon::Settings, || false, move || ui.run(Key::OpenSettings)).into_element(),
        ToolbarItem::AlwaysOnTop => icon_button(32., || Icon::Pin, move || on_top.get(), move || ui.run(Key::ToggleAlwaysOnTop)).into_element(),
        ToolbarItem::Fullscreen => icon_button(32., || Icon::Maximize, || false, || windows::toggle_fullscreen(super::KIND)).into_element(),
    }
}

fn builtin_menu_item(ui: Ui, item: ToolbarItem, panel: Panel, recording: bool, on_top: bool) -> MenuItem {
    if item == ToolbarItem::Capture {
        return MenuItem::submenu(item.label(), capture_menu_items(ui));
    }
    let base = match item {
        ToolbarItem::Plugins => MenuItem::new("プラグインパネル").checked(panel == Panel::Plugins),
        ToolbarItem::Tracks => MenuItem::new(item.label()).checked(panel == Panel::Tracks),
        ToolbarItem::Channels => MenuItem::new(item.label()).checked(panel == Panel::Channels),
        ToolbarItem::Info => MenuItem::new(item.label()).checked(panel == Panel::Info),
        ToolbarItem::Record => MenuItem::new(if recording { "録画を停止" } else { "録画を開始" }).checked(recording),
        ToolbarItem::AlwaysOnTop => MenuItem::new(item.label()).checked(on_top),
        _ => MenuItem::new(item.label()),
    };
    base.on_select(move || match item {
        ToolbarItem::Tracks => ui.toggle(Panel::Tracks),
        ToolbarItem::Channels => ui.toggle(Panel::Channels),
        ToolbarItem::Guide => ui.run(Key::OpenGuide),
        ToolbarItem::Library => ui.run(Key::OpenLibrary),
        ToolbarItem::OpenFile => open_file(),
        ToolbarItem::Info => ui.toggle(Panel::Info),
        ToolbarItem::Plugins => ui.toggle(Panel::Plugins),
        ToolbarItem::Record => ui.run(Key::ToggleRecording),
        ToolbarItem::Capture => ui.run(Key::Capture),
        ToolbarItem::Settings => ui.run(Key::OpenSettings),
        ToolbarItem::AlwaysOnTop => ui.run(Key::ToggleAlwaysOnTop),
        ToolbarItem::Fullscreen => windows::toggle_fullscreen(super::KIND),
    })
}

#[cfg(feature = "js")]
type PluginButtonItem = ((String, String), String);

#[cfg(not(feature = "js"))]
type PluginButtonItem = ((String, String), String);

#[cfg(feature = "js")]
fn plugin_snapshot(ui: Ui) -> (bool, Vec<PluginButtonItem>) {
    ui.plugins.with(|l| {
        let has_panels = !l.panels(marin_plugins::api::Place::Player).is_empty();
        let buttons = l
            .buttons(marin_plugins::api::Place::Player)
            .into_iter()
            .map(|(plugin, spec)| ((plugin, spec.id), spec.label))
            .collect();
        (has_panels, buttons)
    })
}

#[cfg(not(feature = "js"))]
fn plugin_snapshot(_: Ui) -> (bool, Vec<PluginButtonItem>) {
    (false, Vec::new())
}

#[cfg(feature = "js")]
fn plugin_drawer_button(ui: Ui) -> AnyElement {
    let panel = ui.panel;
    icon_button(32., || Icon::Plugin, move || panel.get() == Panel::Plugins, move || ui.toggle(Panel::Plugins)).into_element()
}

#[cfg(not(feature = "js"))]
fn plugin_drawer_button(_: Ui) -> AnyElement {
    view().into_element()
}

#[cfg(feature = "js")]
fn press_plugin_button(plugin: String, id: String, label: String) {
    std::thread::spawn(move || {
        if let Some(host) = crate::plugins::host()
            && let Err(e) = host.press_button(&plugin, &id, None)
        {
            host.notice(&plugin, format!("{label}: 失敗: {e}"), marin_plugins::api::NotifyLevel::Error);
        }
    });
}

#[cfg(not(feature = "js"))]
fn press_plugin_button(_: String, _: String, _: String) {}

fn render_plugin_buttons(ui: Ui, buttons: &[PluginButtonItem], visible: &[usize], has_overflow: bool) -> Vec<AnyElement> {
    let mut out: Vec<AnyElement> = visible
        .iter()
        .map(|&idx| {
            let ((plugin, id), label) = buttons[idx].clone();
            let shown = label.clone();
            capped_button(&shown, MAX_PLUGIN_BTN_W, move || press_plugin_button(plugin.clone(), id.clone(), label.clone())).into_element()
        })
        .collect();
    if has_overflow {
        let overflow: Vec<PluginButtonItem> = buttons
            .iter()
            .enumerate()
            .filter(|(idx, _)| !visible.contains(idx))
            .map(|(_, item)| item.clone())
            .collect();
        out.push(
            overflow_button(TOOLBAR_ICON_W, false, move |e| {
                let mut menu = Vec::new();
                append_plugin_menu_items(&mut menu, &overflow);
                ui.popup_at_press(menu, e, TOOLBAR_ICON_W);
            })
            .into_element(),
        );
    }
    out
}

fn append_plugin_menu_items(menu: &mut Vec<MenuItem>, buttons: &[PluginButtonItem]) {
    let mut last_plugin: Option<&str> = None;
    for ((plugin, id), label) in buttons {
        if let Some(prev) = last_plugin
            && prev != plugin
        {
            menu.push(MenuItem::separator());
        }
        last_plugin = Some(plugin.as_str());
        let (plugin, id, label_for_run) = (plugin.clone(), id.clone(), label.clone());
        menu.push(MenuItem::new(label).on_select(move || press_plugin_button(plugin.clone(), id.clone(), label_for_run.clone())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_left_spec_shrinks_within_448pt_budget() {
        let spec = compute_left_spec(448., true, true, Some("LIVE"), true);
        assert!(spec.estimated_w + RIGHT_MIN_W + 8. <= 448. + 1.);
        assert!(!spec.show_chapters);
        assert!(!spec.show_cm);
        assert_eq!(spec.slider_w, 0.);
    }

    #[test]
    fn wide_left_spec_keeps_all_controls() {
        let spec = compute_left_spec(1088., true, true, Some("LIVE"), true);
        assert!(spec.show_chapters);
        assert!(spec.show_time);
        assert!(spec.show_live);
        assert!(spec.show_cm);
        assert_eq!(spec.slider_w, 76.);
    }

    #[test]
    fn behind_live_pill_never_pushes_volume_past_the_budget() {
        let behind = "LIVE に戻る (-0:00)";
        assert!(live_pill_w(behind) > live_pill_w("LIVE"));
        for w in (448..=1088).step_by(8) {
            let inner_w = w as f32;
            let spec = compute_left_spec(inner_w, true, true, Some(behind), true);
            assert!(spec.estimated_w <= (inner_w - RIGHT_MIN_W - 8.).max(150.), "{inner_w}: {spec:?}");
        }
        let at_live = compute_left_spec(560., false, true, Some("LIVE"), false);
        let behind = compute_left_spec(560., false, true, Some(behind), false);
        assert!(at_live.show_live && at_live.slider_w > 0.);
        assert!(!behind.show_live || behind.slider_w < at_live.slider_w);
    }

    #[test]
    fn capture_split_button_uses_wider_toolbar_slot() {
        assert_eq!(toolbar_item_width(ToolbarItem::Capture), CAPTURE_SPLIT_W);
        assert_eq!(toolbar_item_width(ToolbarItem::Settings), TOOLBAR_ICON_W);
    }
}
