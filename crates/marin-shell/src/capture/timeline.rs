//! Capture timeline UI:
//! - Row 1: full-range overview bar (`timeshift_bar`) with viewport lens, zoom controls (`-`,
//!   clickable span badge, `+`), and `現在の再生位置`.
//! - Row 2: multi-track timeline (`TC` timecode ruler, `V1` video filmstrip across the visible
//!   range, `字幕` ARIB caption track, `CH` chapter/commercial track, and full-height playhead).

use marin_core::chapter::ChapterKind as CoreChapterKind;
use marin_player_core::picker::{format_zoom_span, ruler_ticks};
use marin_player_core::timeshift::{self, SECOND};
use nsh_core::prelude::*;

use super::core;
use super::model::{FILMSTRIP_COUNT, position_label, recording_ms};
use super::thumbs::{self, ScannedCaption, ThumbKey, ThumbReq};
use super::view::{Cap, recording_span_ms_opt};
use crate::icons::Icon;
use crate::kit::icon_button;
use crate::theme::{ACCENT, ACCENT_SOFT, BORDER, CAPTION, FILL, FILL_HOVER, LIVE, TEXT, TEXT_2, TEXT_3, WARN, c};

const GUTTER_W: f32 = 44.;
const TC_H: f32 = 20.;
const V1_H: f32 = 56.;
const SUB_H: f32 = 22.;
const CH_H: f32 = 18.;

/// Row 1: full-range Navigator / Overview Bar + zoom controls + `現在の再生位置`.
/// Keeps `bar` as a direct child of Row 1 (first child of `controls`) so `scripts/check-capture.sh`
/// coordinates (`16 + bx + bw * frac`, `cy + 8 + by + bh / 2`) remain centered on `bar`.
pub fn timeshift_bar(cap: Cap) -> View {
    let fractions = computed(move || {
        cap.generation.get();
        let selected = cap.selected.get();
        if let Some((pos, duration)) = cap.with_scene(|s| s.position_ms(selected)).flatten() {
            let shown = cap
                .scrub
                .get()
                .map(|f| recording_ms(f, duration))
                .or_else(|| cap.scrub_ms.get().map(|ms| ms.round().max(0.) as u64))
                .or_else(|| cap.pending_ms.get())
                .unwrap_or(pos)
                .min(duration);
            return Some((0., (shown as f64 / duration.max(1) as f64) as f32, position_label(shown, duration)));
        }
        let t = cap.timeline.get()?;
        let cti_ticks = (cap.cti_ms_tracked() * 90.).round() as i64;
        let at = cap
            .scrub
            .get()
            .unwrap_or_else(|| t.fraction(cti_ticks));
        let behind = match cap.scrub.get() {
            Some(f) => t.live - t.at_fraction(f),
            None => (t.live - cti_ticks).max(0),
        };
        Some((t.fraction(t.oldest), at, if behind < 2 * SECOND { "LIVE付近".to_owned() } else { timeshift::behind_label(behind) }))
    });
    let lens = computed(move || {
        cap.generation.get();
        let vp = cap.viewport.get();
        let has_rec = cap.with_scene(|s| s.recording.as_ref().map(|r| r.probe.duration_ms)).flatten();
        if let Some(duration) = has_rec {
            let d = duration.max(1) as f64;
            let l = if vp.start_ms.is_finite() { (vp.start_ms / d).clamp(0., 1.) as f32 } else { 0. };
            let r = if vp.end_ms.is_finite() { (vp.end_ms / d).clamp(0., 1.) as f32 } else { 1. };
            let w = (r - l).clamp(0.01, 1.0);
            return (l.clamp(0., (1.0 - w).max(0.)), w, format_zoom_span(vp.span_ms(), d));
        }
        if let Some(t) = cap.timeline.get() {
            let domain_span = ((t.live - t.oldest) as f64 / 90.).max(1.);
            let l = t.fraction((vp.start_ms * 90.) as i64);
            let r = t.fraction((vp.end_ms * 90.) as i64);
            let w = (r - l).clamp(0.01, 1.0);
            return (l.clamp(0., (1.0 - w).max(0.)), w, format_zoom_span(vp.span_ms(), domain_span));
        }
        (0., 1., "全体".to_owned())
    });
    let marks = computed(move || {
        cap.generation.get();
        cap.with_scene(|s| {
            let Some(rec) = &s.recording else { return (Vec::new(), Vec::new()) };
            let duration = rec.probe.duration_ms;
            let frac = |ms: u64| (ms as f64 / duration.max(1) as f64).clamp(0., 1.) as f32;
            let cms = rec
                .chapters
                .iter()
                .filter(|ch| ch.kind == CoreChapterKind::Commercial)
                .map(|ch| (frac(ch.start_ms), frac(ch.end_ms.unwrap_or(duration))))
                .collect::<Vec<_>>();
            let ticks = rec
                .chapters
                .iter()
                .filter(|ch| ch.start_ms > 0 && ch.start_ms < duration)
                .map(|ch| frac(ch.start_ms))
                .collect::<Vec<_>>();
            (cms, ticks)
        })
        .unwrap_or_default()
    });
    let oldest = move || fractions.get().map_or(0., |f| f.0);
    let at = move || fractions.get().map_or(0., |f| f.1);
    let jump = move |glyph: Icon, seek: bool, sign: i64| icon_button(26., move || glyph, || false, move || cap.jump_step(seek, sign));
    let at_fraction = move |x: f32| (x / cap.bar_w.get().max(1.)).clamp(0., 1.);
    let bar = view()
        .flex_1()
        .min_w(px(40.))
        .h(px(22.))
        .justify_center()
        .cursor(Cursor::Pointer)
        .on_layout(move |b: &Bounds<Points>| {
            cap.bar_w.replace(b.size.width.0);
            println!("capture: timeshift bar x={} y={} w={} h={}", b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0);
        })
        .pointer_events(PointerEvents::BoxOnly)
        .claim_touches(TouchClaim::on_start())
        .keep_touches(true)
        .on_responder_grant(move |e: &ResponderEvent| cap.scrub_to(at_fraction(e.location.x.0)))
        .on_responder_move(move |e: &ResponderEvent| cap.scrub_to(at_fraction(e.location.x.0)))
        .on_responder_release(move |_: &ResponderEvent| {
            if let Some(frac) = cap.scrub.get_untracked() {
                cap.scrub_end(frac);
            }
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            if let Some(frac) = cap.scrub.get_untracked() {
                cap.scrub_end(frac);
            }
        })
        .child(
            view()
                .h(px(5.))
                .w_full()
                .rounded_full()
                .bg(c(0xFFFFFF18))
                .child(view().absolute().top(px(0.)).bottom(px(0.)).right(px(0.)).rounded_full().bg(c(0xFFFFFF2E)).style_with(move |s| s.left(relative(oldest()))))
                .child(dynamic(move || {
                    marks.with(|(cms, _)| {
                        cms.iter()
                            .map(|&(a, b)| view().absolute().top(px(0.)).bottom(px(0.)).bg(c((WARN & 0xFFFFFF00) | 0x59)).style_with(move |s| s.left(relative(a)).w(relative((b - a).max(0.)))))
                            .collect::<Vec<_>>()
                    })
                }))
                .child(
                    view()
                        .absolute()
                        .top(px(0.))
                        .bottom(px(0.))
                        .rounded_full()
                        .bg(c(ACCENT))
                        .style_with(move |s| s.left(relative(oldest())).w(relative((at() - oldest()).max(0.)))),
                )
                .child(dynamic(move || {
                    marks.with(|(_, ticks)| {
                        ticks
                            .iter()
                            .map(|&a| view().absolute().top(px(-3.)).bottom(px(-3.)).w(px(2.)).translate_x(relative(-0.5)).rounded_full().bg(c(0xFFFFFFE6)).style_with(move |s| s.left(relative(a))))
                            .collect::<Vec<_>>()
                    })
                })),
        )
        .child(
            // Viewport lens showing the visible timeline range inside the overview bar.
            view()
                .absolute()
                .top(px(3.))
                .bottom(px(3.))
                .rounded(px(3.))
                .bg(c(0x3DB2FF24))
                .border_1()
                .border_color(c(0x3DB2FF88))
                .style_with(move |s| {
                    let (l, w, _) = lens.get();
                    s.left(relative(l)).w(relative(w))
                }),
        )
        .child(
            view()
                .absolute()
                .w(px(13.))
                .h(px(13.))
                .rounded_full()
                .bg(c(TEXT))
                .border_2()
                .border_color(c(ACCENT))
                .translate_x(relative(-0.5))
                .style_with(move |s| s.left(relative(at()))),
        );
    let label = move || fractions.get().map_or_else(String::new, |f| f.2.clone());
    let zoom_btn = move |sym: &'static str, factor: f64| {
        view()
            .flex_none()
            .w(px(22.))
            .h(px(22.))
            .rounded(px(5.))
            .items_center()
            .justify_center()
            .bg(c(FILL))
            .border_1()
            .border_color(c(BORDER))
            .hover(|s| s.bg(c(FILL_HOVER)))
            .cursor(Cursor::Pointer)
            .on_press(move || cap.zoom_by(factor))
            .child(text(sym).text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
    };
    let zoom_badge = view()
        .flex_none()
        .h(px(22.))
        .min_w(px(40.))
        .px(px(7.))
        .rounded(px(5.))
        .items_center()
        .justify_center()
        .bg(c(FILL))
        .border_1()
        .border_color(c(BORDER))
        .hover(|s| s.bg(c(FILL_HOVER)))
        .cursor(Cursor::Pointer)
        .on_press(move || cap.zoom_toggle())
        .child(text(move || lens.get().2).tabular_nums().text_size(px(CAPTION)).text_color(c(TEXT_2)));

    view()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .opacity(move || if cap.loading.get() { 0.6_f32 } else { 1.0 })
        .child(view().flex_row().gap(px(2.)).child(jump(Icon::ChevronsLeft, true, -1)).child(jump(Icon::ChevronLeft, false, -1)))
        .child(bar)
        .child(text(label).flex_none().ml(px(4.)).min_w(px(54.)).tabular_nums().text_size(px(CAPTION)).text_color(c(TEXT_2)))
        .child(view().flex_row().gap(px(2.)).child(jump(Icon::ChevronRight, false, 1)).child(jump(Icon::ChevronsRight, true, 1)))
        .child(view().flex_none().flex_row().items_center().gap(px(3.)).child(zoom_btn("-", 1.65)).child(zoom_badge).child(zoom_btn("+", 0.6)))
        .child(
            view()
                .flex_none()
                .flex_row()
                .h(px(26.))
                .px(px(10.))
                .gap(px(6.))
                .items_center()
                .rounded_full()
                .bg(c(FILL))
                .border_1()
                .border_color(c(BORDER))
                .hover(|s| s.bg(c(FILL_HOVER)))
                .cursor(Cursor::Pointer)
                .on_press(|| core().send(crate::core::Msg::CaptureImmediate))
                .child(view().w(px(6.)).h(px(6.)).rounded_full().bg(c(LIVE)))
                .child(text("現在の再生位置").text_size(px(CAPTION)).font_weight(FontWeight::MEDIUM).text_color(c(TEXT))),
        )
}

/// Row 2: multi-track timeline (`TC` ruler, `V1` filmstrip, `字幕` caption spans, `CH`
/// chapter/commercial track, and full-height playhead).
pub fn nle_timeline(cap: Cap) -> View {
    let has_chapters = computed(move || {
        cap.generation.get();
        cap.with_scene(|s| s.recording.as_ref().is_some_and(|r| !r.chapters.is_empty())).unwrap_or(false)
    });
    let gutter_row = |label: &'static str, h_pt: f32, color: u32| {
        view()
            .h(px(h_pt))
            .w_full()
            .px(px(6.))
            .justify_center()
            .border_b_1()
            .border_color(c(BORDER))
            .child(text(label).text_size(px(10.)).font_weight(FontWeight::MEDIUM).text_color(c(color)))
    };
    let gutter = view()
        .flex_none()
        .w(px(GUTTER_W))
        .bg(c(0x101218FF))
        .border_r_1()
        .border_color(c(BORDER))
        .child(gutter_row("TC", TC_H, TEXT_3))
        .child(gutter_row("V1", V1_H, ACCENT))
        .child(gutter_row("字幕", SUB_H, TEXT_2))
        .child(when(move || has_chapters.get(), move || {
            view()
                .h(px(CH_H))
                .w_full()
                .px(px(6.))
                .justify_center()
                .child(text("CH").text_size(px(10.)).font_weight(FontWeight::MEDIUM).text_color(c(WARN)))
        }));

    let cti_frac = computed(move || {
        let vp = cap.viewport.get();
        let ms = cap.cti_ms_tracked();
        ((vp.start_ms - 1.0)..=(vp.end_ms + 1.0)).contains(&ms).then(|| vp.ms_to_fraction(ms))
    });

    let track_stack = view()
        .flex_1()
        .min_w(px(40.))
        .on_layout(move |b: &Bounds<Points>| {
            let w = b.size.width.0;
            if w > 1. && (w - cap.track_w.get_untracked()).abs() > 0.5 {
                cap.track_w.set(w);
            }
        })
        .on_wheel(move |e: &WheelEvent| cap.timeline_wheel(e))
        .child(tc_ruler(cap))
        .child(v1_filmstrip(cap))
        .child(caption_track(cap))
        .child(when(move || has_chapters.get(), move || chapter_track(cap)))
        .child(
            // Full-height playhead overlay; ignores pointer events so track drags and clicks pass through.
            when(move || cti_frac.get().is_some(), move || {
                view()
                    .pointer_events(PointerEvents::None)
                    .absolute()
                    .top(px(0.))
                    .bottom(px(0.))
                    .w(px(2.))
                    .translate_x(relative(-0.5))
                    .bg(c(ACCENT))
                    .style_with(move |s| s.left(relative(cti_frac.get().unwrap_or(0.))))
                    .child(view().absolute().top(px(1.)).left(px(-5.)).w(px(12.)).h(px(9.)).rounded(px(2.)).bg(c(ACCENT)))
            }),
        );

    view()
        .flex_row()
        .rounded(px(6.))
        .overflow_hidden()
        .bg(c(0x0E1015FF))
        .border_1()
        .border_color(c(BORDER))
        .child(gutter)
        .child(track_stack)
}

fn tc_ruler(cap: Cap) -> View {
    let ticks = computed(move || {
        cap.generation.get();
        let vp = cap.viewport.get();
        let w = cap.track_w.get().max(200.);
        ruler_ticks(vp.start_ms, vp.end_ms, w).2
    });
    let origin_frac = computed(move || {
        cap.generation.get();
        let vp = cap.viewport.get();
        let ms = cap.origin_ms()?;
        (vp.start_ms..=vp.end_ms).contains(&ms).then(|| vp.ms_to_fraction(ms))
    });
    view()
        .h(px(TC_H))
        .w_full()
        .overflow_hidden()
        .bg(c(0x13151DFF))
        .border_b_1()
        .border_color(c(BORDER))
        .cursor(Cursor::ColResize)
        .pointer_events(PointerEvents::BoxOnly)
        .claim_touches(TouchClaim::on_start())
        .keep_touches(true)
        .on_responder_grant(move |e: &ResponderEvent| cap.scrub_nle(e.location.x.0))
        .on_responder_move(move |e: &ResponderEvent| cap.scrub_nle(e.location.x.0))
        .on_responder_release(move |_: &ResponderEvent| cap.scrub_nle_end())
        .on_responder_terminate(move |_: &ResponderEvent| cap.scrub_nle_end())
        .child(dynamic(move || {
            ticks.with(|list| {
                list.iter()
                    .map(|tick| {
                        let frac = tick.frac;
                        let h_px = if tick.major { 7. } else { 4. };
                        let tick_color = if tick.major { 0xFFFFFF4D } else { 0xFFFFFF22 };
                        let show_label = frac <= 0.94;
                        view()
                            .absolute()
                            .bottom(px(0.))
                            .top(px(0.))
                            .w(px(72.))
                            .style_with(move |s| s.left(relative(frac)))
                            .child(view().absolute().bottom(px(0.)).left(px(0.)).w(px(1.)).h(px(h_px)).bg(c(tick_color)))
                            .child(tick.label.as_ref().filter(|_| show_label).map(|lbl| {
                                view()
                                    .absolute()
                                    .top(px(2.))
                                    .left(px(3.))
                                    .child(text(lbl.clone()).whitespace_nowrap().tabular_nums().text_size(px(10.)).text_color(c(TEXT_2)))
                            }))
                    })
                    .collect::<Vec<_>>()
            })
        }))
        .child(when(move || origin_frac.get().is_some(), move || {
            view()
                .absolute()
                .top(px(0.))
                .bottom(px(0.))
                .w(px(1.))
                .bg(c(0xFFFFFF66))
                .style_with(move |s| s.left(relative(origin_frac.get().unwrap_or(0.))))
        }))
}

fn v1_filmstrip(cap: Cap) -> View {
    let session_band = computed(move || {
        cap.generation.get();
        let vp = cap.viewport.get();
        let (s_start, s_end) = cap.session_span_ms()?;
        if s_end < vp.start_ms || s_start > vp.end_ms {
            return None;
        }
        let l = vp.ms_to_fraction(s_start.max(vp.start_ms));
        let r = vp.ms_to_fraction(s_end.min(vp.end_ms));
        Some((l, (r - l).max(0.005)))
    });
    let origin_frac = computed(move || {
        cap.generation.get();
        let vp = cap.viewport.get();
        let ms = cap.origin_ms()?;
        (vp.start_ms..=vp.end_ms).contains(&ms).then(|| vp.ms_to_fraction(ms))
    });
    let tiles = dynamic(move || {
        cap.generation.get();
        cap.thumb_gen.get();
        let vp = cap.viewport.get();
        let span = vp.span_ms().max(1.0);
        let session_span = cap.session_span_ms();
        let buffer_id = cap.buffer_id.get();
        let slot_times: [f64; FILMSTRIP_COUNT] = std::array::from_fn(|slot| {
            vp.start_ms + ((slot as f64 + 0.5) / FILMSTRIP_COUNT as f64) * span
        });
        let in_session: [bool; FILMSTRIP_COUNT] = std::array::from_fn(|slot| {
            session_span.is_some_and(|(s_start, s_end)| {
                slot_times[slot] >= s_start - 8.5 && slot_times[slot] <= s_end + 8.5
            })
        });

        // Resolve all out-of-session tiles in a single `with_scene` and a single `with_index`
        // lock acquisition using O(log N) keyframe binary search.
        enum SlotPlan {
            None,
            Buffer { buffer: marin_buffer::RingBuffer, offset: u64 },
            Recording {
                source: std::sync::Arc<dyn marin_ts::seek::TsSource>,
                probe: marin_ts::seek::TsProbe,
                source_ptr: usize,
                bucket_ms: u64,
            },
        }
        let video_pid = cap.with_scene(|s| s.video_pid).flatten();
        let plans: [SlotPlan; FILMSTRIP_COUNT] = cap
            .with_scene(|s| {
                if let Some(rec) = &s.recording {
                    let rec_span = recording_span_ms_opt(&s.buffer, rec);
                    let source_ptr = std::sync::Arc::as_ptr(&rec.source) as *const () as usize;
                    s.buffer.with_index(|index| {
                        std::array::from_fn(|slot| {
                            if in_session[slot] {
                                return SlotPlan::None;
                            }
                            let target_ms = slot_times[slot].max(0.0).round() as u64;
                            if target_ms > rec.probe.duration_ms {
                                return SlotPlan::None;
                            }
                            if rec_span.is_some_and(|(a, b)| (a..=b).contains(&target_ms)) {
                                let elapsed =
                                    (target_ms as i64 - rec.base_elapsed_ms as i64) * SECOND / 1000;
                                if let Some(kf) = timeshift::nearest_keyframe(index, s.video_pid, elapsed) {
                                    return SlotPlan::Buffer {
                                        buffer: s.buffer.clone(),
                                        offset: kf.offset,
                                    };
                                }
                            }
                            let bucket_ms = thumbs::recording_bucket_ms(target_ms, span);
                            SlotPlan::Recording {
                                source: rec.source.clone(),
                                probe: rec.probe.clone(),
                                source_ptr,
                                bucket_ms,
                            }
                        })
                    })
                } else {
                    s.buffer.with_index(|index| {
                        std::array::from_fn(|slot| {
                            if in_session[slot] {
                                return SlotPlan::None;
                            }
                            let elapsed = (slot_times[slot] * 90.0).round() as i64;
                            match timeshift::nearest_keyframe(index, s.video_pid, elapsed) {
                                Some(kf) => SlotPlan::Buffer {
                                    buffer: s.buffer.clone(),
                                    offset: kf.offset,
                                },
                                None => SlotPlan::None,
                            }
                        })
                    })
                }
            })
            .unwrap_or_else(|| std::array::from_fn(|_| SlotPlan::None));

        plans
            .into_iter()
            .enumerate()
            .map(|(slot, plan)| {
                let src = if in_session[slot] {
                    cap.session_thumb_at_ms(slot_times[slot])
                } else {
                    match plan {
                        SlotPlan::None => None,
                        SlotPlan::Buffer { buffer, offset } => {
                            let key = ThumbKey::Buffer { buffer_id, offset, video_pid };
                            thumbs::lookup_or_request(key, || {
                                Some(ThumbReq::Buffer { key, buffer, offset })
                            })
                        }
                        SlotPlan::Recording { source, probe, source_ptr, bucket_ms } => {
                            let key = ThumbKey::Recording {
                                source_ptr,
                                total_bytes: probe.total_bytes,
                                bucket_ms,
                                video_pid,
                            };
                            thumbs::lookup_or_request(key, || {
                                Some(ThumbReq::Recording {
                                    key,
                                    source,
                                    probe,
                                    target_ms: bucket_ms,
                                })
                            })
                        }
                    }
                };
                let tile = view().flex_1().h_full().overflow_hidden().bg(c(0x14161EFF)).child(
                    src.map(|img| image(img).w_full().h_full().object_fit(ResizeMode::Stretch)),
                );
                if slot + 1 < FILMSTRIP_COUNT {
                    tile.border_r_1().border_color(c(0x00000044))
                } else {
                    tile
                }
            })
            .collect::<Vec<_>>()
    });

    view()
        .h(px(V1_H))
        .w_full()
        .bg(c(0x12131AFF))
        .border_b_1()
        .border_color(c(BORDER))
        .cursor(Cursor::ColResize)
        .pointer_events(PointerEvents::BoxOnly)
        .claim_touches(TouchClaim::on_start())
        .keep_touches(true)
        .on_responder_grant(move |e: &ResponderEvent| cap.scrub_nle(e.location.x.0))
        .on_responder_move(move |e: &ResponderEvent| cap.scrub_nle(e.location.x.0))
        .on_responder_release(move |_: &ResponderEvent| cap.scrub_nle_end())
        .on_responder_terminate(move |_: &ResponderEvent| cap.scrub_nle_end())
        .child(view().absolute().inset_0().flex_row().child(tiles))
        .child(when(move || session_band.get().is_some(), move || {
            view().absolute().top(px(0.)).h(px(2.)).bg(c(ACCENT)).style_with(move |s| {
                let (l, w) = session_band.get().unwrap_or((0., 0.));
                s.left(relative(l)).w(relative(w))
            })
        }))
        .child(when(move || origin_frac.get().is_some(), move || {
            view()
                .absolute()
                .top(px(0.))
                .bottom(px(0.))
                .w(px(1.5))
                .translate_x(relative(-0.5))
                .bg(c(0xFFFFFF66))
                .style_with(move |s| s.left(relative(origin_frac.get().unwrap_or(0.))))
        }))
}

fn caption_track(cap: Cap) -> View {
    effect(move || {
        cap.generation.get();
        let vp = cap.viewport.get();
        let source_id = cap.source_id.get();
        let session_span = cap.session_span_ms();
        cap.with_scene(|s| {
            // Trigger asynchronous wider caption scan when viewport spans >20s or extends beyond
            // the session's built-in caption lookback/lookahead window.
            let need_wide = vp.span_ms() > 20_000.0
                || session_span.is_some_and(|(a, b)| vp.start_ms < a - 18_000.0 || vp.end_ms > b + 500.0);
            if need_wide {
                thumbs::request_caption_scan(
                    source_id,
                    &s.buffer,
                    s.recording.as_ref(),
                    s.caption_track,
                    vp.start_ms,
                    vp.end_ms,
                );
            }
        });
    });

    let clips = computed(move || {
        cap.generation.get();
        cap.caption_gen.get();
        let vp = cap.viewport.get();
        let source_id = cap.source_id.get();

        cap.with_scene(|s| {
            let session_spans = s.session.captions().spans();
            let mapped_session: Vec<ScannedCaption> = if let Some(rec) = &s.recording {
                session_spans
                    .iter()
                    .map(|sp| {
                        let s_ms = marin_ts::seek::elapsed_ms(&rec.probe, sp.start_pts) as f64;
                        let e_ms = s_ms + (sp.end_pts.since(sp.start_pts).max(0) as f64 / 90.0);
                        ScannedCaption {
                            start_ms: s_ms,
                            end_ms: e_ms,
                            text: sp.text.clone(),
                            resolved_end: sp.resolved_end,
                        }
                    })
                    .collect()
            } else {
                let sel = s.session.selected.min(s.session.frames.len().saturating_sub(1));
                let anchor_pts = s.session.frames.get(sel).map(|f| f.pts);
                let anchor_ms = cap.frame_ms_at(sel).unwrap_or(0.0);
                anchor_pts
                    .map(|pts| thumbs::spans_relative_to_target(&session_spans, pts, anchor_ms))
                    .unwrap_or_default()
            };

            let mut combined = mapped_session;
            for wide in thumbs::scanned_captions(source_id, s.caption_track) {
                if let Some(prev) = combined
                    .iter_mut()
                    .find(|c| (c.start_ms - wide.start_ms).abs() < 250.0)
                {
                    if wide.resolved_end && !prev.resolved_end {
                        *prev = wide;
                    }
                } else {
                    combined.push(wide);
                }
            }

            combined
                .into_iter()
                .filter(|sp| sp.end_ms > vp.start_ms && sp.start_ms < vp.end_ms)
                .map(|sp| {
                    let cs = sp.start_ms.max(vp.start_ms);
                    let ce = sp.end_ms.min(vp.end_ms);
                    let l = vp.ms_to_fraction(cs);
                    let w = (vp.ms_to_fraction(ce) - l).max(0.008);
                    let seek_ms = (sp.start_ms + 17.0).min(sp.end_ms);
                    (seek_ms, l, w, sp.text)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
    });

    view()
        .h(px(SUB_H))
        .w_full()
        .bg(c(0x0D0F14FF))
        .border_b_1()
        .border_color(c(BORDER))
        .child(dynamic(move || {
            clips.with(|list| {
                list.iter()
                    .map(|(start_ms, l, w, label)| {
                        let target_ms = *start_ms;
                        let (l, w) = (*l, *w);
                        view()
                            .absolute()
                            .top(px(2.))
                            .bottom(px(2.))
                            .px(px(4.))
                            .justify_center()
                            .rounded(px(3.))
                            .bg(c(ACCENT_SOFT))
                            .border_1()
                            .border_color(c(ACCENT))
                            .overflow_hidden()
                            .cursor(Cursor::Pointer)
                            .hover(|s| s.bg(c(0x3DB2FF44)))
                            .style_with(move |s| s.left(relative(l)).w(relative(w)))
                            .on_press(move || cap.seek_to_ms(target_ms))
                            .child(text(label.clone()).min_w_0().whitespace_nowrap().truncate().text_size(px(10.)).text_color(c(TEXT)))
                    })
                    .collect::<Vec<_>>()
            })
        }))
}

fn chapter_track(cap: Cap) -> View {
    let clips = computed(move || {
        cap.generation.get();
        let vp = cap.viewport.get();
        cap.with_scene(|s| {
            let Some(rec) = &s.recording else { return Vec::new() };
            let duration = rec.probe.duration_ms as f64;
            rec.chapters
                .iter()
                .filter_map(|ch| {
                    let s_ms = ch.start_ms as f64;
                    let e_ms = ch.end_ms.map_or(duration, |e| e as f64);
                    if e_ms <= vp.start_ms || s_ms >= vp.end_ms {
                        return None;
                    }
                    let l = vp.ms_to_fraction(s_ms.max(vp.start_ms));
                    let w = (vp.ms_to_fraction(e_ms.min(vp.end_ms)) - l).max(0.006);
                    let is_cm = ch.kind == CoreChapterKind::Commercial;
                    Some((ch.start_ms, l, w, is_cm, ch.title.clone()))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
    });

    view()
        .h(px(CH_H))
        .w_full()
        .bg(c(0x0B0D12FF))
        .child(dynamic(move || {
            clips.with(|list| {
                list.iter()
                    .map(|(start_ms, l, w, is_cm, title)| {
                        let target_ms = *start_ms;
                        let (l, w, is_cm) = (*l, *w, *is_cm);
                        let bg = if is_cm { (WARN & 0xFFFFFF00) | 0x38 } else { 0xFFFFFF18 };
                        let border = if is_cm { WARN } else { BORDER };
                        let fg = if is_cm { WARN } else { TEXT_2 };
                        view()
                            .absolute()
                            .top(px(2.))
                            .bottom(px(2.))
                            .px(px(4.))
                            .justify_center()
                            .rounded(px(3.))
                            .bg(c(bg))
                            .border_1()
                            .border_color(c(border))
                            .overflow_hidden()
                            .cursor(Cursor::Pointer)
                            .style_with(move |s| s.left(relative(l)).w(relative(w)))
                            .on_press(move || cap.seek_to_ms(target_ms as f64))
                            .child(text(title.clone()).min_w_0().whitespace_nowrap().truncate().text_size(px(9.5)).text_color(c(fg)))
                    })
                    .collect::<Vec<_>>()
            })
        }))
}
