//! The hover bars: the top bar with what plays, and the bottom bar with the seek bar, playback,
//! volume and the buttons that open panels and windows. They fade with `model::Chrome`.

use marin_player_core::keymap::Command as Key;
use marin_player_core::playback::clock_label;
use marin_player_core::player::Command;
use marin_player_core::state::ToolbarItem;
use marin_player_core::timeshift::Goal;
use nsh_core::prelude::*;

use super::{Panel, Ui, core, open_file};
use crate::icons::Icon;
use crate::kit::{icon_button, slider};
use crate::theme::{ACCENT, ACCENT_SOFT, BAR, BODY, CAPTION, FILL, LIVE, SMALL, TEXT, TEXT_2, TEXT_3, WARN, c};
use crate::windows;

/// Left padding that clears the traffic lights on macOS.
const LEADING: f32 = if cfg!(target_os = "macos") { 78. } else { 16. };
const CM_SPAN: u32 = (WARN & 0xFFFFFF00) | 0x59;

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
                    .px(px(10.))
                    .py(px(4.))
                    .rounded_full()
                    .bg(c(FILL))
                    .child(text(move || status.get().unwrap_or_default()).text_size(px(CAPTION)).text_color(c(TEXT_2)))
            },
        ))
        .children(windows::window_buttons(super::KIND))
}

fn bottom_bar(ui: Ui) -> View {
    let hover = ui.hover(|h| &mut h.bottom);
    let leave = hover.clone();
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
        .child(view().flex_row().items_center().justify_between().child(left_controls(ui)).child(right_controls(ui)))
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
            view()
                .h(px(18.))
                .justify_center()
                .cursor(Cursor::Pointer)
                .on_layout(move |b: &Bounds<Points>| width.set(b.size.width.0))
                .pointer_events(PointerEvents::BoxOnly)
                .claim_touches(TouchClaim::on_start())
                .keep_touches(true)
                .on_responder_grant(move |e: &ResponderEvent| {
                    ui.dragging.set(true);
                    ui.scrub.set(Some(frac(e)));
                })
                .on_responder_move(move |e: &ResponderEvent| ui.scrub.set(Some(frac(e))))
                .on_responder_release(move |_: &ResponderEvent| {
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

fn left_controls(ui: Ui) -> View {
    let paused = ui.read(|s| s.paused);
    let chapters = ui.read(|s| s.has_chapters);
    let position = ui.read(|s| s.position_ms);
    let live = ui.read(|s| s.live_source);
    let at_live = ui.read(|s| s.at_live);
    let live_label = ui.read(|s| s.live_label.clone());
    let cm = ui.read(|s| s.has_commercials);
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
            move || chapters.get(),
            move || icon_button(30., move || glyph, || false, move || core().command(Command::JumpChapter { forward })),
        )
    };
    view()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .child(icon_button(34., move || if paused.get() { Icon::Play } else { Icon::Pause }, || false, move || ui.run(Key::TogglePause)))
        .child(chapter_button(Icon::ChevronsLeft, false))
        .child(icon_button(30., || Icon::Back, || false, move || core().command(Command::SeekRelative(-step.get_untracked()))))
        .child(icon_button(30., || Icon::Forward, || false, move || core().command(Command::SeekRelative(step.get_untracked()))))
        .child(chapter_button(Icon::ChevronsRight, true))
        .child(when(
            move || time.with(Option::is_some),
            move || text(move || time.get().unwrap_or_default()).px(px(6.)).text_size(px(CAPTION)).text_color(c(TEXT_2)),
        ))
        .child(when(
            move || live.get(),
            move || {
                pill(move || at_live.get(), LIVE, 0xFF453A2E, move || live_label.get(), || core().command(Command::SeekTimeshift(Goal::Live)))
            },
        ))
        .child(when(
            move || cm.get(),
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
        .child(
            slider(
                move || level.get(),
                move |f| {
                    ui.dragging.set(true);
                    core().edit(false, move |s| {
                        s.volume = f;
                        s.muted = f <= 0.001;
                    });
                },
                move || {
                    ui.dragging.set(false);
                    println!("volume: set {:.2}", level.get_untracked());
                    core().send(crate::core::Msg::SaveSettings);
                },
            )
            .w(px(76.)),
        )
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

fn right_controls(ui: Ui) -> View {
    let toolbar = ui.read(|s| s.prefs.toolbar.clone());
    view()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .child(dynamic(move || {
            toolbar
                .get()
                .into_iter()
                .flat_map(|item| toolbar_controls(ui, item))
                .collect::<Vec<_>>()
        }))
}

fn toolbar_controls(ui: Ui, item: ToolbarItem) -> Vec<AnyElement> {
    let panel = ui.panel;
    match item {
        ToolbarItem::Tracks => {
            let has_tracks = ui.read(|s| !s.tracks.is_empty());
            vec![
                when(
                    move || has_tracks.get(),
                    move || icon_button(32., || Icon::Sliders, move || panel.get() == Panel::Tracks, move || ui.toggle(Panel::Tracks)),
                )
                .into_element(),
            ]
        }
        ToolbarItem::Channels => {
            let mirakurun = ui.read(|s| s.has_mirakurun);
            vec![
                when(
                    move || mirakurun.get(),
                    move || icon_button(32., || Icon::Channels, move || panel.get() == Panel::Channels, move || ui.toggle(Panel::Channels)),
                )
                .into_element(),
            ]
        }
        ToolbarItem::Guide => {
            let mirakurun = ui.read(|s| s.has_mirakurun);
            vec![
                when(
                    move || mirakurun.get(),
                    move || icon_button(32., || Icon::Guide, || false, move || ui.run(Key::OpenGuide)),
                )
                .into_element(),
            ]
        }
        ToolbarItem::Library => vec![icon_button(32., || Icon::Storage, || false, move || ui.run(Key::OpenLibrary)).into_element()],
        ToolbarItem::OpenFile => vec![icon_button(32., || Icon::FolderOpen, || false, open_file).into_element()],
        ToolbarItem::Info => vec![icon_button(32., || Icon::Info, move || panel.get() == Panel::Info, move || ui.toggle(Panel::Info)).into_element()],
        ToolbarItem::Plugins => plugin_controls(ui),
        ToolbarItem::Record => {
            let live = ui.read(|s| s.live_source);
            let recording = ui.read(|s| s.record_label.is_some());
            vec![
                when(
                    move || live.get(),
                    move || {
                        icon_button(
                            32.,
                            move || if recording.get() { Icon::Square } else { Icon::Record },
                            move || recording.get(),
                            move || ui.run(Key::ToggleRecording),
                        )
                    },
                )
                .into_element(),
            ]
        }
        ToolbarItem::Capture => vec![icon_button(32., || Icon::Camera, || false, move || ui.run(Key::Capture)).into_element()],
        ToolbarItem::Settings => vec![icon_button(32., || Icon::Settings, || false, move || ui.run(Key::OpenSettings)).into_element()],
        ToolbarItem::AlwaysOnTop => {
            let on_top = ui.read(|s| s.prefs.always_on_top);
            vec![icon_button(32., || Icon::Pin, move || on_top.get(), move || ui.run(Key::ToggleAlwaysOnTop)).into_element()]
        }
        ToolbarItem::Fullscreen => vec![
            icon_button(32., || Icon::Maximize, || false, || {
                windows::toggle_fullscreen(super::KIND);
            })
            .into_element(),
        ],
    }
}

#[cfg(feature = "js")]
fn plugin_controls(ui: Ui) -> Vec<AnyElement> {
    vec![plugin_button(ui), plugin_buttons(ui)]
}

#[cfg(not(feature = "js"))]
fn plugin_controls(_: Ui) -> Vec<AnyElement> {
    Vec::new()
}

/// Opens the plugin panel drawer, while an enabled plugin has a panel.
#[cfg(feature = "js")]
fn plugin_button(ui: Ui) -> AnyElement {
    let panel = ui.panel;
    when(
        move || ui.plugins.with(|l| !l.panels(marin_plugins::api::Place::Player).is_empty()),
        move || icon_button(32., || Icon::Plugin, move || panel.get() == Panel::Plugins, move || ui.toggle(Panel::Plugins)),
    )
    .into_element()
}

/// The enabled plugins' player buttons; a press runs the plugin's handler off the UI thread.
#[cfg(feature = "js")]
fn plugin_buttons(ui: Ui) -> AnyElement {
    dynamic(move || {
        let buttons = ui.plugins.with(|l| l.buttons(marin_plugins::api::Place::Player));
        (!buttons.is_empty()).then(|| {
            view().flex_row().gap(px(4.)).child(
                buttons
                    .into_iter()
                    .map(|(plugin, spec)| {
                        let shown = spec.label.clone();
                        crate::kit::button(&shown, None, false, move || {
                            let (plugin, id, label) = (plugin.clone(), spec.id.clone(), spec.label.clone());
                            std::thread::spawn(move || {
                                if let Some(host) = crate::plugins::host()
                                    && let Err(e) = host.press_button(&plugin, &id, None)
                                {
                                    host.notice(&plugin, format!("{label}: 失敗: {e}"), marin_plugins::api::NotifyLevel::Error);
                                }
                            });
                        })
                    })
                    .collect::<Vec<_>>(),
            )
        })
    })
    .into_element()
}

#[cfg(not(feature = "js"))]
fn plugin_buttons(_: Ui) -> Option<AnyElement> {
    None
}
