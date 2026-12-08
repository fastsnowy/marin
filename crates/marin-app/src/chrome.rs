//! Frameless player overlay: hover top bar, bottom playback/timeshift/volume bar, and the
//! right-side channel drawer with service logos and programme progress.

use std::sync::Arc;
use std::time::Instant;

use gpui::{
    AnyElement, Bounds, Context, Corners, FontWeight, MouseButton, Pixels, RenderImage, SharedString, Window, canvas, div, prelude::*, px,
};
use marin_core::chapter::ChapterKind;
use marin_guide::Band;
use marin_plugin_host::types::NotifyLevel;
use marin_plugin_host::{StepRef, World};

use crate::enrich::EnrichView;
use crate::icons::Icon;
use crate::jst::{self, now_ms};
use crate::model::Playback;
use crate::plugin_ui;
use crate::plugins;
use crate::prefs;
use crate::record;
use crate::theme::{self, ACCENT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, LIVE, R_MD, R_SM, SMALL, SURFACE, TEXT, TEXT_2, TEXT_3, TITLE, WARN};
use crate::timeshift::{self, Goal, Timeline};
use crate::playback::{self, PlaybackOrigin};
use crate::{GuideState, Marin};

const DRAWER_W: f32 = 310.;
/// CM chapters on the seek bar: `WARN` at low alpha.
const CM_SPAN: u32 = (WARN & 0xFFFFFF00) | 0x59;
/// Chapter boundaries on the seek bar.
const CHAPTER_TICK: u32 = 0xFFFFFFE6;

impl Marin {
    /// Hover top and bottom bars, faded by `Chrome::opacity`.
    pub fn render_chrome(&self, now: Instant, timeline: Option<Timeline>, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let opacity = self.chrome.opacity(now);
        if opacity <= 0.01 {
            return None;
        }
        let top = self.render_top_bar(window, cx);
        let bottom = self.render_bottom_bar(timeline, window.is_fullscreen(), cx);
        Some(
            div()
                .absolute()
                .inset_0()
                .opacity(opacity)
                .flex()
                .flex_col()
                .justify_between()
                .child(top)
                .child(bottom)
                .into_any_element(),
        )
    }

    /// The recording in the top bar: elapsed time and, when armed, the programme-end stop time.
    /// It hides with the controls. Clicking it stops the recording.
    fn render_record_pill(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        let r = self.recording.as_ref()?;
        let stop_at = record::stop_at(prefs::get(cx).record_stop_at_program_end, self.recording_program_end());
        let label: SharedString = match stop_at {
            _ if r.is_stopping() => "保存中...".into(),
            Some(end) => format!("録画中 {} · {} で停止", record::elapsed_label(r.elapsed()), jst::hhmm(end)).into(),
            None => format!("録画中 {}", record::elapsed_label(r.elapsed())).into(),
        };
        Some(
            corner_pill()
                .flex_none()
                .id("record-pill")
                .cursor_pointer()
                .hover(|d| d.border_color(theme::c(LIVE)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| this.toggle_recording(cx)))
                .child(div().size(px(8.)).rounded_full().bg(theme::c(LIVE)))
                .child(label),
        )
    }

    /// Centered status pill shown while no video frame is on screen yet (tuning or tune failure),
    /// so first-launch errors are visible even when the hover chrome is hidden.
    pub fn render_empty_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let status = self.status.as_ref()?;
        let failed = !self.is_busy_tuning() && self.tuned.is_none();
        let (icon, color) = if failed { (Icon::Alert, WARN) } else { (Icon::Channels, ACCENT) };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    theme::panel()
                        .max_w(px(520.))
                        .px(px(18.))
                        .py(px(14.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .child(theme::icon(icon, 16., color))
                                .child(div().text_size(px(BODY)).text_color(theme::c(TEXT)).child(SharedString::from(status.clone()))),
                        )
                        .when(failed, |d| {
                            d.child(
                                theme::button("empty-status-retry", "再試行", Some(Icon::Back), true).on_click(cx.listener(|this, _, window, cx| {
                                    this.retry_tune(window, cx);
                                })),
                            )
                        }),
                )
                .into_any_element(),
        )
    }

    /// Pills in the top right corner, below the top bar: a notice and a capture being prepared.
    pub fn render_corner(&self) -> Option<AnyElement> {
        let notice = self.notice.as_ref().map(|n| {
            let (glyph, color) = match n.level {
                NotifyLevel::Info => (Icon::Check, ACCENT),
                NotifyLevel::Warn => (Icon::Alert, theme::WARN),
                NotifyLevel::Error => (Icon::Alert, LIVE),
            };
            corner_pill().max_w(px(520.)).child(theme::icon(glyph, 13., color)).child(div().min_w_0().truncate().child(SharedString::from(n.text.clone())))
        });
        let capture = self.opening_capture.is_some().then(|| corner_pill().child(theme::icon(Icon::Camera, 13., ACCENT)).child("キャプチャを準備中..."));
        if notice.is_none() && capture.is_none() {
            return None;
        }
        Some(
            div()
                .absolute()
                .top(px(64.))
                .right(px(16.))
                .flex()
                .flex_col()
                .items_end()
                .gap(px(6.))
                .children(notice)
                .children(capture)
                .into_any_element(),
        )
    }

    fn render_top_bar(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let now = now_ms();
        let (logo, title, subtitle) = match (&self.playback, self.live()) {
            (PlaybackOrigin::File(f), _) => (
                None,
                f.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "ファイル再生".into()),
                "ローカルファイル".to_owned(),
            ),
            (PlaybackOrigin::Recorded(r), _) => {
                let p = &r.program;
                let mut sub = vec![playback::backend_label(p.backend).to_owned()];
                sub.extend(p.channel_name.clone());
                if p.start_at > 0 {
                    sub.push(format!("{} {}", jst::date(p.start_at), jst::hhmm(p.start_at)));
                }
                (None, p.title.clone(), sub.join("  "))
            }
            (PlaybackOrigin::Live, None) => (None, "marin".to_owned(), String::new()),
            (PlaybackOrigin::Live, Some(live)) => {
                let logo = self.logos.get(live.service.id);
                let on = live.guide.now_next(live.service.id, now);
                let sub = match (on.now, &live.guide_state) {
                    (Some(p), _) => format!(
                        "{}–{}  {}  (残り{}分)",
                        jst::hhmm(p.start_at),
                        jst::hhmm(p.end_at()),
                        p.name.as_deref().unwrap_or("(番組名なし)"),
                        jst::minutes_left(now, p.end_at())
                    ),
                    (None, GuideState::Loading) => "番組情報を読み込み中...".into(),
                    (None, GuideState::Failed(e)) => format!("番組情報エラー: {e}"),
                    (None, GuideState::Ready) => "番組情報なし".into(),
                };
                (logo, live.service.name.clone(), sub)
            }
        };

        let content = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .children(logo.map(|img| logo_box(img, 36., 22.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(div().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(theme::c(TEXT)).truncate().child(title))
                    .when(!subtitle.is_empty(), |d| {
                        d.child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).truncate().child(subtitle))
                    }),
            )
            .children(self.render_record_pill(cx))
            .children(self.enrich.render_pill())
            .when_some(self.status.clone(), |d, s| {
                d.child(
                    div()
                        .flex_none()
                        .px(px(10.))
                        .py(px(4.))
                        .rounded_full()
                        .bg(theme::c(FILL))
                        .text_size(px(CAPTION))
                        .text_color(theme::c(TEXT_2))
                        .child(s),
                )
            });
        // The bar holds the caption buttons on Windows, so hovering them keeps the controls up.
        theme::title_bar("top-bar", window, None, content, None)
            .h(px(56.))
            .bg(theme::c(0x0B0C10CC))
            .border_b_1()
            .border_color(theme::c(0xFFFFFF0D))
            .on_hover(cx.listener(|this, hovered, _, _| {
                this.hover.top = *hovered;
            }))
    }

    fn render_bottom_bar(&self, timeline: Option<Timeline>, fullscreen: bool, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let paused = self.tuned.as_ref().is_some_and(|t| t.head.player.is_paused());
        let is_live_source = self.tuned.as_ref().is_some_and(|t| t.live);
        let at_live = self.tuned.as_ref().is_none_or(|t| t.head.mode == Playback::Live);
        let has_mirakurun = self.mirakurun.is_some();
        let position = self.playback_position_ms();
        let has_chapters = !self.playback.chapters().is_empty();
        let has_commercials = self.playback.has_commercials();

        let seek_bar = match position {
            Some((pos, duration)) => Some(self.render_recording_seek_bar(pos, duration, cx)),
            None => self.render_seek_bar(timeline, cx),
        };
        let time_label = position.map(|(pos, duration)| {
            let shown = self.scrub_fraction.map_or(pos, |f| (f64::from(f) * duration as f64) as u64);
            div()
                .flex_none()
                .px(px(6.))
                .text_size(px(CAPTION))
                .text_color(theme::c(TEXT_2))
                .child(format!("{} / {}", playback::clock_label(shown), playback::clock_label(duration)))
        });

        let live_pill = if is_live_source {
            let label: SharedString = if at_live {
                "LIVE".into()
            } else {
                let behind = timeline.map(|t| timeshift::behind_label(t.behind())).unwrap_or_else(|| "-0:00".into());
                format!("LIVE に戻る ({behind})").into()
            };
            Some(
                div()
                    .id("live-pill")
                    .flex_none()
                    .h(px(26.))
                    .px(px(10.))
                    .rounded_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .text_size(px(CAPTION))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(at_live, |d| d.bg(theme::c(0xFF453A2E)).text_color(theme::c(TEXT)))
                    .when(!at_live, |d| d.bg(theme::c(FILL)).text_color(theme::c(TEXT_2)).hover(|d| d.bg(theme::c(FILL_HOVER)).text_color(theme::c(TEXT))))
                    .on_click(cx.listener(|this, _, _, _| {
                        this.seek_timeshift(Goal::Live);
                    }))
                    .child(div().size(px(7.)).rounded_full().bg(theme::c(if at_live { LIVE } else { TEXT_3 })))
                    .child(label),
            )
        } else {
            None
        };

        let settings = prefs::get(cx);
        let always_on_top = settings.always_on_top;
        let vol = if settings.muted { 0.0 } else { settings.volume };
        let has_panels = !settings.pipeline.panels.is_empty();
        let has_overlays_installed = !plugin_ui::manifests_for_world(World::Overlay, cx).is_empty() || !plugin_ui::manifests_for_world(World::Command, cx).is_empty();
        let any_overlay_active = !settings.pipeline.overlays.is_empty();
        let vol_icon = if settings.muted || vol <= 0.001 {
            Icon::Muted
        } else if vol < 0.5 {
            Icon::VolumeLow
        } else {
            Icon::Volume
        };

        let volume_bounds = self.volume_bounds.clone();
        let volume_slider = div()
            .id("volume-slider")
            .w(px(76.))
            .h(px(28.))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                this.dragging_volume = true;
                this.set_volume_from_x(ev.position.x, cx);
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(4.))
                    .rounded_full()
                    .bg(theme::c(0xFFFFFF2E))
                    .child(div().h_full().w(gpui::relative(vol.clamp(0.0, 1.0))).rounded_full().bg(theme::c(TEXT)))
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, (), _, _| {
                                volume_bounds.set(Some(bounds));
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            );

        let seek_step = i64::from(settings.clamped_seek_step_secs());
        let auto_skip_cm = settings.auto_skip_cm;
        let cm_pill = has_commercials.then(|| {
            div()
                .id("cm-skip-pill")
                .flex_none()
                .h(px(26.))
                .px(px(10.))
                .rounded_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .text_size(px(CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .when(auto_skip_cm, |d| d.bg(theme::c(theme::ACCENT_SOFT)).text_color(theme::c(ACCENT)))
                .when(!auto_skip_cm, |d| d.bg(theme::c(FILL)).text_color(theme::c(TEXT_2)).hover(|d| d.bg(theme::c(FILL_HOVER)).text_color(theme::c(TEXT))))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.last_auto_skipped_cm_ms = None;
                    prefs::edit(cx, |s| s.auto_skip_cm = !s.auto_skip_cm);
                }))
                .child(div().size(px(7.)).rounded_full().bg(theme::c(if auto_skip_cm { ACCENT } else { TEXT_3 })))
                .child("CMスキップ")
        });
        let left_controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(theme::icon_button("btn-play", if paused { Icon::Play } else { Icon::Pause }, 34.).on_click(cx.listener(|this, _, _, _| {
                this.toggle_pause();
            })))
            .when(has_chapters, |d| {
                d.child(theme::icon_button("btn-prev-chapter", Icon::ChevronsLeft, 30.).on_click(cx.listener(|this, _, _, cx| {
                    this.jump_chapter(false, cx);
                })))
            })
            .child(theme::icon_button("btn-back10", Icon::Back, 30.).on_click(cx.listener(move |this, _, _, cx| {
                this.seek_relative(-seek_step, cx);
            })))
            .child(theme::icon_button("btn-fwd10", Icon::Forward, 30.).on_click(cx.listener(move |this, _, _, cx| {
                this.seek_relative(seek_step, cx);
            })))
            .when(has_chapters, |d| {
                d.child(theme::icon_button("btn-next-chapter", Icon::ChevronsRight, 30.).on_click(cx.listener(|this, _, _, cx| {
                    this.jump_chapter(true, cx);
                })))
            })
            .children(time_label)
            .children(live_pill)
            .children(cm_pill)
            .child(div().w(px(6.)))
            .child(theme::icon_button("btn-mute", vol_icon, 30.).on_click(cx.listener(|this, _, _, cx| {
                this.toggle_mute(cx);
            })))
            .child(volume_slider);

        let has_track_choices = self.has_track_choices();

        let right_controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .when(has_track_choices, |d| {
                d.child(
                    theme::icon_button("btn-tracks", Icon::Sliders, 32.)
                        .when(self.tracks_open, |b| b.bg(theme::c(FILL_ACTIVE)))
                        .on_click(cx.listener(|this, _, _, _| {
                            this.tracks_open = !this.tracks_open;
                            if this.tracks_open {
                                this.channels_open = false;
                                this.overlay_menu_open = false;
                                this.plugin_panel_open = false;
                                this.program_info_open = false;
                            }
                        })),
                )
            })
            .when(has_mirakurun, |d| {
                d.child(
                    theme::icon_button("btn-channels", Icon::Channels, 32.)
                        .when(self.channels_open, |b| b.bg(theme::c(FILL_ACTIVE)))
                        .on_click(cx.listener(|this, _, _, _| {
                            this.channels_open = !this.channels_open;
                            if this.channels_open {
                                this.tracks_open = false;
                                this.overlay_menu_open = false;
                                this.plugin_panel_open = false;
                                this.program_info_open = false;
                            }
                        })),
                )
                .child(theme::icon_button("btn-guide", Icon::Guide, 32.).on_click(cx.listener(|this, _, _, cx| {
                    this.open_guide(cx);
                })))
            })
            .child(theme::icon_button("btn-library", Icon::Storage, 32.).on_click(cx.listener(|this, _, _, cx| {
                this.open_library(cx);
            })))
            .child(theme::icon_button("btn-open-file", Icon::FolderOpen, 32.).on_click(cx.listener(|this, _, _, cx| {
                this.prompt_open_file(cx);
            })))
            .child(
                if self.program_info_open {
                    theme::icon_button_in("btn-program-info", Icon::Info, 32., ACCENT).bg(theme::c(theme::ACCENT_SOFT))
                } else {
                    theme::icon_button("btn-program-info", Icon::Info, 32.)
                }
                .on_click(cx.listener(|this, _, _, _| {
                    this.toggle_program_info();
                })),
            )
            .when(has_overlays_installed, |d| {
                d.child(
                    theme::icon_button("btn-overlays", Icon::Enricher, 32.)
                        .relative()
                        .when(self.overlay_menu_open, |b| b.bg(theme::c(FILL_ACTIVE)))
                        .when(any_overlay_active, |b| {
                            b.child(
                                div()
                                    .absolute()
                                    .top(px(5.))
                                    .right(px(5.))
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(theme::c(ACCENT)),
                            )
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_overlay_menu(cx);
                        })),
                )
            })
            .when(has_panels, |d| {
                d.child(
                    theme::icon_button("btn-plugin-panel", Icon::Plugin, 32.)
                        .when(self.plugin_panel_open, |b| b.bg(theme::c(FILL_ACTIVE)))
                        .on_click(cx.listener(|this, _, _, _| {
                            this.plugin_panel_open = !this.plugin_panel_open;
                            if this.plugin_panel_open {
                                this.tracks_open = false;
                                this.channels_open = false;
                                this.overlay_menu_open = false;
                                this.program_info_open = false;
                            }
                        })),
                )
            })
            .when(is_live_source, |d| {
                let button = if self.recording.is_some() {
                    theme::icon_button_in("btn-record", Icon::Square, 32., LIVE).bg(theme::c(0xFF453A2E))
                } else {
                    theme::icon_button("btn-record", Icon::Record, 32.)
                };
                d.child(button.on_click(cx.listener(|this, _, _, cx| this.toggle_recording(cx))))
            })
            .child(theme::icon_button("btn-capture", Icon::Camera, 32.).on_click(cx.listener(|this, _, _, cx| {
                this.capture(cx);
            })))
            .child(theme::icon_button("btn-settings", Icon::Settings, 32.).on_click(cx.listener(|this, _, _, cx| {
                this.open_settings(cx);
            })))
            .child(
                if always_on_top {
                    theme::icon_button_in("btn-always-on-top", Icon::Pin, 32., ACCENT).bg(theme::c(theme::ACCENT_SOFT))
                } else {
                    theme::icon_button("btn-always-on-top", Icon::Pin, 32.)
                }
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_always_on_top(cx);
                })),
            )
            .child(
                theme::icon_button("btn-fullscreen", if fullscreen { Icon::Minimize } else { Icon::Maximize }, 32.).on_click(cx.listener(|_, _, window, _| {
                    window.toggle_fullscreen();
                })),
            );

        div()
            .id("bottom-bar")
            .flex_none()
            .px(px(16.))
            .pt(px(8.))
            .pb(px(12.))
            .bg(theme::c(0x0B0C10D8))
            .border_t_1()
            .border_color(theme::c(0xFFFFFF0D))
            .on_hover(cx.listener(|this, hovered, _, _| {
                this.hover.bottom = *hovered;
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(seek_bar)
            .child(div().flex().flex_row().items_center().justify_between().child(left_controls).child(right_controls))
    }

    fn render_seek_bar(&self, timeline: Option<Timeline>, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        let t = timeline?;
        let oldest_frac = t.fraction(t.oldest);
        let at_frac = self.scrub_fraction.unwrap_or_else(|| t.fraction(t.at));
        let seek_bounds = self.seek_bounds.clone();
        Some(
            div()
                .id("seek-bar")
                .w_full()
                .h(px(18.))
                .flex()
                .items_center()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &gpui::MouseDownEvent, _, _| {
                    this.dragging_seek = true;
                    this.update_scrub_from_x(ev.position.x);
                }))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(4.))
                        .rounded_full()
                        .bg(theme::c(0xFFFFFF20))
                        // Buffered span
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(gpui::relative(oldest_frac))
                                .right_0()
                                .rounded_full()
                                .bg(theme::c(0xFFFFFF38)),
                        )
                        // Played portion inside buffered span
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(gpui::relative(oldest_frac))
                                .w(gpui::relative((at_frac - oldest_frac).max(0.0)))
                                .rounded_full()
                                .bg(theme::c(ACCENT)),
                        )
                        // Thumb dot
                        .child(
                            div()
                                .absolute()
                                .top(px(-4.))
                                .left(gpui::relative(at_frac))
                                .ml(px(-6.))
                                .size(px(12.))
                                .rounded_full()
                                .bg(theme::c(0xFFFFFFFF))
                                .shadow(vec![theme::shadow(0x00000080, 1., 4.)]),
                        )
                        .child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, (), _, _| {
                                    seek_bounds.set(Some(bounds));
                                },
                            )
                            .absolute()
                            .inset_0(),
                        ),
                ),
        )
    }

    /// The seek bar of a recording: its whole length, with CM chapters shaded and a tick at each
    /// chapter boundary.
    fn render_recording_seek_bar(&self, pos_ms: u64, duration_ms: u64, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let duration = duration_ms.max(1) as f32;
        let frac = |ms: u64| (ms as f32 / duration).clamp(0.0, 1.0);
        let at_frac = self.scrub_fraction.unwrap_or_else(|| frac(pos_ms));
        let chapters = self.playback.chapters();
        let commercials = chapters.iter().filter(|c| c.kind == ChapterKind::Commercial).map(|c| {
            let (start, end) = (frac(c.start_ms), frac(c.end_ms.unwrap_or(duration_ms)));
            div().absolute().top_0().bottom_0().left(gpui::relative(start)).w(gpui::relative((end - start).max(0.0))).bg(theme::c(CM_SPAN))
        });
        let ticks = chapters.iter().filter(|c| c.start_ms > 0 && c.start_ms < duration_ms).map(|c| {
            div().absolute().top(px(-3.)).bottom(px(-3.)).left(gpui::relative(frac(c.start_ms))).w(px(2.)).ml(px(-1.)).rounded_full().bg(theme::c(CHAPTER_TICK))
        });
        let seek_bounds = self.seek_bounds.clone();
        div()
            .id("seek-bar")
            .w_full()
            .h(px(18.))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &gpui::MouseDownEvent, _, _| {
                this.dragging_seek = true;
                this.update_scrub_from_x(ev.position.x);
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(4.))
                    .rounded_full()
                    .bg(theme::c(0xFFFFFF38))
                    .children(commercials)
                    .child(div().absolute().top_0().bottom_0().left_0().w(gpui::relative(at_frac)).rounded_full().bg(theme::c(ACCENT)))
                    .children(ticks)
                    .child(
                        div()
                            .absolute()
                            .top(px(-4.))
                            .left(gpui::relative(at_frac))
                            .ml(px(-6.))
                            .size(px(12.))
                            .rounded_full()
                            .bg(theme::c(0xFFFFFFFF))
                            .shadow(vec![theme::shadow(0x00000080, 1., 4.)]),
                    )
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, (), _, _| {
                                seek_bounds.set(Some(bounds));
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            )
    }

    /// Right-sliding channel panel with logos, current programme, and progress bar.
    pub fn render_channel_drawer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.channels_open {
            return None;
        }
        let live = self.live()?;
        let playing_live = self.playback.is_live();
        let now = now_ms();
        let band = self.channel_band;

        let band_tabs = theme::segmented(Band::ALL.into_iter().map(|b| {
            (
                div()
                    .id(("ch-band", b as usize))
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.channel_band = b;
                    }))
                    .child(b.label()),
                b == band,
            )
        }));

        let rows = live
            .guide
            .services()
            .iter()
            .filter(|s| Band::of(s) == band)
            .enumerate()
            .map(|(i, service)| {
                let selected = playing_live && service.id == live.service.id;
                let logo = self.logos.get(service.id);
                let has_logo = logo.is_some();
                let on = live.guide.now_next(service.id, now).now;
                let prog_name: SharedString = on.and_then(|p| p.name.clone()).unwrap_or_default().into();
                let progress = on.map(|p| {
                    let dur = (p.end_at() - p.start_at).max(1) as f32;
                    ((now - p.start_at) as f32 / dur).clamp(0.0, 1.0)
                });
                let target = service.clone();
                div()
                    .id(("ch-row", i))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(R_MD))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(theme::c(theme::ACCENT_SOFT)).border_1().border_color(theme::c(0x3DB2FF66)))
                    .when(!selected, |d| d.hover(|d| d.bg(theme::c(FILL_HOVER))))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_service(target.clone(), window, cx);
                    }))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .children(logo.map(|img| logo_box(img, 36., 22.)))
                            .when(!has_logo, |d| {
                                d.child(
                                    div()
                                        .w(px(36.))
                                        .h(px(22.))
                                        .flex_none()
                                        .rounded(px(4.))
                                        .bg(theme::c(FILL))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(theme::icon(Icon::Channels, 12., TEXT_3)),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(BODY))
                                            .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                            .text_color(theme::c(TEXT))
                                            .truncate()
                                            .child(SharedString::from(service.name.clone())),
                                    )
                                    .when(!prog_name.is_empty(), |d| {
                                        d.child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_2)).truncate().child(prog_name))
                                    }),
                            ),
                    )
                    .when_some(progress, |d, frac| {
                        d.child(
                            div()
                                .w_full()
                                .h(px(2.5))
                                .rounded_full()
                                .bg(theme::c(0xFFFFFF1A))
                                .child(div().h_full().w(gpui::relative(frac)).rounded_full().bg(theme::c(if selected { ACCENT } else { TEXT_3 }))),
                        )
                    })
            });

        Some(
            theme::panel()
                .id("channel-drawer")
                .absolute()
                .top(px(64.))
                .right(px(12.))
                .bottom(px(88.))
                .w(px(DRAWER_W))
                .flex()
                .flex_col()
                .overflow_hidden()
                .on_hover(cx.listener(|this, hovered, _, _| {
                    this.hover.channels = *hovered;
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex_none()
                        .px(px(14.))
                        .py(px(12.))
                        .border_b_1()
                        .border_color(theme::c(BORDER))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(div().text_size(px(TITLE)).font_weight(FontWeight::SEMIBOLD).child("チャンネル"))
                                .child(theme::icon_button("ch-close", Icon::Close, 28.).on_click(cx.listener(|this, _, _, _| {
                                    this.channels_open = false;
                                }))),
                        )
                        .child(band_tabs),
                )
                .child(
                    div()
                        .id("ch-list")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p(px(8.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(rows),
                )
                .into_any_element(),
        )
    }

    pub fn toggle_overlay_menu(&mut self, cx: &mut Context<Self>) {
        self.overlay_menu_open = !self.overlay_menu_open;
        if self.overlay_menu_open {
            self.tracks_open = false;
            self.channels_open = false;
            self.plugin_panel_open = false;
            self.program_info_open = false;
            for manifest in plugin_ui::manifests_for_world(World::Overlay, cx) {
                let fields = manifest
                    .settings_schema
                    .as_ref()
                    .map(plugin_ui::parse_schema_fields)
                    .unwrap_or_default();
                if !fields.is_empty() {
                    self.overlay_forms.open(manifest.id.clone(), fields, cx);
                }
            }
        }
    }

    /// Floating popover anchored above the bottom bar for toggling overlay plugins (such as
    /// 番組HUD) and adjusting their settings (corner position, elapsed time, etc.) live.
    pub fn render_overlay_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.overlay_menu_open {
            return None;
        }
        let manifests = plugin_ui::manifests_for_world(World::Overlay, cx);
        let commands: Vec<(StepRef, String)> = plugin_ui::manifests_for_world(World::Command, cx)
            .iter()
            .flat_map(|m| m.extensions_for(World::Command).map(|e| (StepRef { plugin: m.id.clone(), extension: e.id.clone() }, e.label.clone())))
            .collect();
        if manifests.is_empty() && commands.is_empty() {
            return None;
        }
        let active_list = plugins::steps(&prefs::get(cx).pipeline, World::Overlay).to_vec();
        let command_section = (!commands.is_empty()).then(|| {
            let buttons = commands.into_iter().enumerate().map(|(i, (step, label))| {
                theme::button(("plugin-command", i), label, Some(Icon::Play), false).on_click(cx.listener(move |this, _, _, cx| {
                    this.run_plugin_command(&step, cx);
                }))
            });
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(theme::section_label("コマンド"))
                .child(div().flex().flex_row().flex_wrap().gap(px(6.)).children(buttons))
        });

        let cards: Vec<_> = manifests
            .into_iter()
            .enumerate()
            .map(|(mi, manifest)| {
                let ext_rows: Vec<_> = manifest
                    .extensions_for(World::Overlay)
                    .enumerate()
                    .map(|(ei, ext)| {
                        let step = StepRef {
                            plugin: manifest.id.clone(),
                            extension: ext.id.clone(),
                        };
                        let enabled = active_list.contains(&step);
                        let m_clone = manifest.clone();
                        let s_clone = step.clone();
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .py(px(2.))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_size(px(SMALL))
                                    .text_color(theme::c(TEXT))
                                    .truncate()
                                    .child(SharedString::from(ext.label.clone())),
                            )
                            .child(
                                theme::switch(("overlay-ext", mi * 32 + ei), enabled).on_click(cx.listener(move |_, _, _, cx| {
                                    plugins::toggle_saved(cx, &m_clone, &s_clone);
                                })),
                            )
                    })
                    .collect();

                let form_el = self.overlay_forms.get(&manifest.id).map(|form| {
                    plugin_ui::render_settings_form(
                        "player-overlay",
                        mi,
                        &manifest.id,
                        form,
                        true,
                        |this: &mut Self| &mut this.overlay_forms,
                        cx,
                    )
                });

                div()
                    .p(px(10.))
                    .rounded(px(R_MD))
                    .bg(theme::c(FILL))
                    .border_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::c(TEXT))
                            .child(SharedString::from(manifest.name.clone())),
                    )
                    .children(ext_rows)
                    .children(form_el)
            })
            .collect();

        Some(
            theme::panel()
                .id("overlay-menu")
                .absolute()
                .right(px(16.))
                .bottom(px(88.))
                .w(px(320.))
                .max_h(px(440.))
                .flex()
                .flex_col()
                .overflow_hidden()
                .on_hover(cx.listener(|this, hovered, _, _| {
                    this.hover.overlay_menu = *hovered;
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex_none()
                        .px(px(14.))
                        .py(px(10.))
                        .border_b_1()
                        .border_color(theme::c(BORDER))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).child("プラグイン"))
                        .child(theme::icon_button("overlay-menu-close", Icon::Close, 26.).on_click(cx.listener(|this, _, _, _| {
                            this.overlay_menu_open = false;
                        }))),
                )
                .child(
                    div()
                        .id("overlay-menu-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .children(command_section)
                        .children(cards),
                )
                .into_any_element(),
        )
    }
}

fn corner_pill() -> gpui::Div {
    div()
        .px(px(12.))
        .py(px(6.))
        .rounded_full()
        .bg(theme::c(SURFACE))
        .border_1()
        .border_color(theme::c(BORDER))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .text_size(px(CAPTION))
        .text_color(theme::c(TEXT))
}

pub fn logo_box(image: Arc<RenderImage>, w: f32, h: f32) -> gpui::Div {
    div()
        .w(px(w))
        .h(px(h))
        .flex_none()
        .rounded(px(R_SM - 2.))
        .overflow_hidden()
        .bg(theme::c(0xFFFFFF10))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds: Bounds<Pixels>, (), window: &mut Window, _| {
                    let _ = window.paint_image(bounds, bounds, Corners::default(), image.clone(), 0, false);
                },
            )
            .size_full(),
        )
}
