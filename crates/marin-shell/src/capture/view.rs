//! The capture window's UI on its engine thread.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use marin_capture::{Format, Target};
#[cfg(feature = "js")]
use marin_plugins::api::Place;
use marin_core::chapter::ChapterKind as CoreChapterKind;
use marin_player_core::keymap::Command as Key;
use marin_player_core::picker::{fraction_to_index, index_to_fraction, sample_indices};
use marin_player_core::picker::{format_rel_time, format_ruler_time};
use marin_player_core::player::CaptureRecording;
use marin_player_core::prefs::effective_caption_font;
use marin_player_core::state::{CaptureCaptionMode, Settings};
use marin_player_core::timeshift::{self, SECOND, Timeline};
use nsh_core::JsonValue;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use super::model::{FILMSTRIP_COUNT, Info, Job, Move, Scene, bindings, load_recording_session, position_label, recording_buffer_covers, recording_span_ms, thumbnail};
use super::scrub::ScrubSource;
use super::{INBOX, KIND, LOADS, core, deliver, out, preview, send, supersede};
use crate::core::SettingsView;
use crate::icons::{Icon, icon};
use crate::kit::{button, icon_button};
#[cfg(feature = "js")]
use crate::kit::{capped_button, estimate_item_width, fit_indices, overflow_button, popup_at_press};
use crate::settings::model::Category;
use crate::theme::{ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, LIVE, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, WARN, c};
use crate::windows;

const BG: u32 = 0x090A0EFF;
/// Wheel travel, in points, that moves one frame.
const SCROLL_STEP: f32 = 18.;
/// Left padding that clears the traffic lights.
const TRAFFIC_LIGHTS: f32 = if cfg!(target_os = "macos") { 78. } else { 16. };
/// How long the filters stay unchanged before the session is decoded through them again.
const REFILTER_SETTLE: Duration = Duration::from_millis(400);
const CAPTION_MODES: [(CaptureCaptionMode, &str); 3] =
    [(CaptureCaptionMode::None, "字幕なし"), (CaptureCaptionMode::Burned, "字幕あり"), (CaptureCaptionMode::Both, "両方")];

/// The capture window's state on its engine thread.
#[derive(Clone, Copy)]
struct Cap {
    scene: Stored<Option<Scene>>,
    /// Changes whenever `scene` does.
    generation: Signal<u64>,
    selected: Signal<usize>,
    settings: Signal<Arc<SettingsView>>,
    note: Signal<Option<String>>,
    busy: Signal<bool>,
    loading: Signal<bool>,
    thumbs: Signal<Rc<Vec<ImageSrc>>>,
    timeline: Signal<Option<Timeline>>,
    /// Where a timeshift jump is going, until its scene arrives.
    pending: Signal<Option<i64>>,
    /// Where a recording jump is going, in ms of the whole recording, until its scene arrives.
    pending_ms: Signal<Option<u64>>,
    /// The timeshift bar's position while it is dragged.
    scrub: Signal<Option<f32>>,
    track_w: Stored<f32>,
    bar_w: Stored<f32>,
    controls_w: Signal<f32>,
    wheel: Stored<f32>,
    /// When a plugin last changed the filters, until the session is decoded through them again.
    filters_changed: Stored<Option<Instant>>,
    #[cfg(feature = "js")]
    plugins: Signal<Arc<crate::plugins::Listing>>,
    /// Whether the plugin panel drawer is open.
    #[cfg(feature = "js")]
    drawer: Signal<bool>,
}

impl Cap {
    fn read<R: PartialEq + 'static>(self, f: impl Fn(&Settings) -> R + 'static) -> Memo<R> {
        computed(move || self.settings.with(|v| f(&v.settings)))
    }

    /// Takes the scene waiting in the inbox.
    fn take_scene(self) {
        let Some(scene) = INBOX.lock().unwrap().take() else { return };
        let selected = scene.session.selected;
        let thumbs: Vec<ImageSrc> = sample_indices(scene.len(), FILMSTRIP_COUNT)
            .into_iter()
            .filter_map(|i| thumbnail(&scene.session.frames[i]))
            .map(|(w, h, rgba)| ImageSrc::rgba(w, h, rgba))
            .collect();
        let timeline = scene.timeline(selected);
        self.scene.replace(Some(scene));
        self.selected.set(selected);
        self.thumbs.set(Rc::new(thumbs));
        self.timeline.set(timeline);
        self.note.set(None);
        self.loading.set(false);
        self.pending.set(None);
        self.pending_ms.set(None);
        self.scrub.set(None);
        self.generation.update(|g| *g += 1);
    }

    fn with_scene<R>(self, f: impl FnOnce(&Scene) -> R) -> Option<R> {
        self.scene.with(|s| s.as_ref().map(f))
    }

    fn select(self, index: usize) {
        if index == self.selected.get_untracked() {
            return;
        }
        let Some(pts) = self.with_scene(|s| s.session.frames[index].pts.ticks()) else { return };
        println!("capture: select index={index} pts={pts}");
        self.selected.set(index);
        self.cancel_load();
    }

    fn step(self, by: Move) {
        let from = self.selected.get_untracked();
        if let Some(to) = self.with_scene(|s| s.step(from, by)) {
            // A step logs even at the ends.
            if to == from {
                let pts = self.with_scene(|s| s.session.frames[to].pts.ticks()).unwrap_or_default();
                println!("capture: select index={to} pts={pts}");
            }
            self.select(to);
        }
    }

    fn cancel_load(self) {
        if self.loading.get_untracked() || self.pending.get_untracked().is_some() || self.pending_ms.get_untracked().is_some() {
            supersede();
            self.loading.set(false);
            self.pending.set(None);
            self.pending_ms.set(None);
        }
    }

    /// Runs a save or copy on its own thread; its status line comes back as the `note` event.
    fn run(self, work: fn(Job) -> Result<String, String>, doing: &str) {
        self.run_with(doing, move |job| {
            work(job).unwrap_or_else(|e| {
                eprintln!("marin: capture: {e}");
                format!("保存失敗: {e}")
            })
        });
    }

    /// Runs `work` on the selected frame's job on its own thread, showing `doing` until its
    /// status line comes back as the `note` event.
    fn run_with(self, doing: &str, work: impl FnOnce(Job) -> String + Send + 'static) {
        if self.busy.get_untracked() {
            return;
        }
        let selected = self.selected.get_untracked();
        let settings = self.settings.with_untracked(|v| v.settings.clone());
        let Some(job) = self.with_scene(|s| s.job(selected, &settings, out(), core().capture_filter())) else { return };
        self.busy.set(true);
        self.note.set(Some(doing.to_owned()));
        std::thread::spawn(move || {
            let note = work(job);
            send("note", JsonValue::Array(vec![note.into(), true.into()]));
        });
    }

    /// Hands the selected frame to capture button `button` of plugin `plugin`.
    #[cfg(feature = "js")]
    fn press(self, plugin: String, button: marin_plugins::api::ButtonSpec) {
        let doing = format!("{}...", button.label);
        self.run_with(&doing, move |job| {
            let Some(host) = crate::plugins::host() else { return "プラグインが動いていません".into() };
            let (program, enrichment) = host.now_playing();
            match job.image(program, enrichment).and_then(|image| host.press_button(&plugin, &button.id, Some(image))) {
                Ok(()) => format!("{}: 完了", button.label),
                Err(e) => {
                    eprintln!("marin: capture button {plugin}/{}: {e}", button.id);
                    format!("{}: 失敗: {e}", button.label)
                }
            }
        });
    }

    /// Answers the plugins waiting for the selected frame (`Marin.captureImage` / `Marin.captureImages`).
    #[cfg(feature = "js")]
    fn answer_image(self) {
        let waiters = super::take_waiters();
        if waiters.is_empty() {
            return;
        }
        let selected = self.selected.get_untracked();
        let settings = self.settings.with_untracked(|v| v.settings.clone());
        let Some(job) = self.with_scene(|s| s.job(selected, &settings, out(), core().capture_filter())) else {
            for waiter in waiters {
                (waiter.reply)(Ok(Vec::new()));
            }
            return;
        };
        let default_mode = settings.capture_caption_mode;
        std::thread::spawn(move || {
            let (program, enrichment) = crate::plugins::host().map(|h| h.now_playing()).unwrap_or_default();
            let prepared = job.prepare();
            let mut cached: Vec<(marin_player_core::state::CaptureCaptionMode, Result<Vec<marin_plugins::api::CaptureImage>, String>)> = Vec::new();
            for waiter in waiters {
                let mode = super::model::resolve_caption_mode(waiter.caption, waiter.single, default_mode);
                let result = match cached.iter().find(|(m, _)| *m == mode) {
                    Some((_, res)) => res.clone(),
                    None => {
                        let res = prepared.images(program.clone(), enrichment.clone(), mode);
                        match &res {
                            Ok(list) => println!("capture: {} image(s) for plugins ({mode:?})", list.len()),
                            Err(e) => println!("capture: image for plugins failed: {e}"),
                        }
                        cached.push((mode, res.clone()));
                        res
                    }
                };
                (waiter.reply)(result);
            }
        });
    }

    /// Opens the session around `elapsed` in the buffer, replacing this one when it is ready.
    fn jump_to(self, elapsed: i64) {
        let Some(buffer) = self.with_scene(|s| s.buffer.clone()) else { return };
        let Some(target) = timeshift::resolve_capture_target(&buffer, elapsed) else { return };
        self.loading.set(true);
        self.pending.set(Some(elapsed));
        self.pending_ms.set(None);
        println!("capture: jump elapsed={elapsed} pts={}", target.pts.ticks());
        self.open_at(target);
    }

    /// Opens the session around `target_ms` of the whole recording, on the current buffer when
    /// it covers the place, else on a slice loaded from the recording's source.
    fn jump_to_recording(self, target_ms: u64) {
        let Some((buffer, rec)) = self.with_scene(|s| s.recording.clone().map(|r| (s.buffer.clone(), r))).flatten() else { return };
        let target_ms = target_ms.min(rec.probe.duration_ms);
        let window_ms = u64::from(self.settings.with_untracked(|v| v.settings.clamped_capture_window_ms()));
        if recording_buffer_covers(&buffer, &rec, target_ms, window_ms) {
            let elapsed = (target_ms as i64 - rec.base_elapsed_ms as i64) * SECOND / 1000;
            let Some(target) = timeshift::resolve_capture_target(&buffer, elapsed) else { return };
            println!("capture: jump elapsed={elapsed} ms={target_ms} pts={}", target.pts.ticks());
            self.start_recording_jump(target_ms);
            self.open_at(target);
        } else {
            println!("capture: jump ms={target_ms}");
            self.start_recording_jump(target_ms);
            self.open_recording(rec, target_ms);
        }
    }

    fn start_recording_jump(self, target_ms: u64) {
        self.loading.set(true);
        self.pending.set(None);
        self.pending_ms.set(Some(target_ms));
    }

    /// Loads the session around `target_ms` from `rec`'s source, replacing this one when ready.
    fn open_recording(self, rec: CaptureRecording, target_ms: u64) {
        let Some((meta, caption)) = self.with_scene(|s| (s.meta.clone(), s.caption_track)) else { return };
        let (window, buffer_dir) = self.settings.with_untracked(|v| (Duration::from_millis(u64::from(v.settings.clamped_capture_window_ms())), v.settings.resolved_buffer_dir()));
        let (load, cancel) = supersede();
        std::thread::spawn(move || {
            let filters = core().filter_generation();
            let filter = core().capture_filter();
            let result = load_recording_session(&rec, target_ms, window, &buffer_dir, caption, filter.as_ref(), &cancel);
            if LOADS.load(Ordering::Acquire) != load {
                return;
            }
            match result {
                Ok(loaded) => {
                    let session = loaded.session;
                    let f = &session.frames;
                    println!(
                        "capture: session frames={} first={} last={} selected={} pts={}",
                        f.len(),
                        f[0].pts.ticks(),
                        f[f.len() - 1].pts.ticks(),
                        session.selected,
                        f[session.selected].pts.ticks()
                    );
                    let read_before = session.read_before();
                    deliver(Scene { session, meta, buffer: loaded.buffer, read_before, caption_track: caption, filters, recording: Some(loaded.recording) });
                }
                Err(e) => {
                    eprintln!("marin: capture jump: {e}");
                    send("note", JsonValue::Array(vec![format!("シーン移動失敗: {e}").into(), false.into()]));
                }
            }
        });
    }

    /// The filters changed and have settled: decodes the session around the selected frame
    /// through them again, keeping the window as it is until it arrives.
    fn refilter_session(self) {
        if self.loading.get_untracked() || self.pending.get_untracked().is_some() || self.pending_ms.get_untracked().is_some() {
            return;
        }
        let selected = self.selected.get_untracked();
        let Some(target) = self.with_scene(|s| s.target(selected)) else { return };
        println!("capture: filters changed, decoding pts={} again", target.pts.ticks());
        self.open_at(target);
    }

    /// Opens the session around `target`, replacing this one when it is ready.
    fn open_at(self, target: Target) {
        let Some((buffer, meta, caption, recording)) = self.with_scene(|s| (s.buffer.clone(), s.meta.clone(), s.caption_track, s.recording.clone())) else { return };
        let window = Duration::from_millis(u64::from(self.settings.with_untracked(|v| v.settings.clamped_capture_window_ms())));
        let (load, cancel) = supersede();
        std::thread::spawn(move || {
            let filters = core().filter_generation();
            let filter = core().capture_filter();
            let result = marin_capture::open_preview_session_immediate_with_caption(&buffer, target, window, cancel, caption.0, caption.1, filter.as_ref());
            if LOADS.load(Ordering::Acquire) != load {
                return;
            }
            match result {
                Ok(session) => {
                    let f = &session.frames;
                    println!(
                        "capture: session frames={} first={} last={} selected={} pts={}",
                        f.len(),
                        f[0].pts.ticks(),
                        f[f.len() - 1].pts.ticks(),
                        session.selected,
                        f[session.selected].pts.ticks()
                    );
                    let read_before = session.read_before();
                    deliver(Scene { session, meta, buffer, read_before, caption_track: caption, filters, recording });
                }
                Err(e) => {
                    eprintln!("marin: capture timeshift: {e}");
                    send("note", JsonValue::Array(vec![format!("シーン移動失敗: {e}").into(), false.into()]));
                }
            }
        });
    }

    /// A timeshift jump of the seek step (`seek`) or of the decoded window's span, `sign` times.
    /// In a recording the step is in ms of the whole recording, from the pending jump or the
    /// selected frame's position.
    fn jump_step(self, seek: bool, sign: i64) {
        let selected = self.selected.get_untracked();
        if let Some((pos, duration)) = self.with_scene(|s| s.position_ms(selected)).flatten() {
            let delta_ms = self.settings.with_untracked(|v| {
                if seek { i64::from(v.settings.clamped_seek_step_secs()) * 1000 } else { scene_step(&v.settings) * 1000 / SECOND }
            });
            let base = self.pending_ms.get_untracked().unwrap_or(pos);
            let target = (base as i64 + sign * delta_ms).clamp(0, duration as i64) as u64;
            self.jump_to_recording(target);
            return;
        }
        let ticks = self.settings.with_untracked(|v| {
            if seek { i64::from(v.settings.clamped_seek_step_secs()) * SECOND } else { scene_step(&v.settings) }
        });
        self.jump_by(sign * ticks);
    }

    fn jump_by(self, ticks: i64) {
        let Some(t) = self.timeline.get_untracked() else { return };
        let base = self.pending.get_untracked().unwrap_or(t.at);
        self.jump_to((base + ticks).clamp(t.oldest, t.live));
    }

    fn wheel(self, e: &WheelEvent) {
        let d = e.delta.points(Points(20.));
        let primary = if d.x.0.abs() > d.y.0.abs() { d.x.0 } else { d.y.0 };
        let n = self.wheel.with(|acc| {
            *acc += primary;
            let n = (*acc / SCROLL_STEP).trunc();
            *acc -= n * SCROLL_STEP;
            n as isize
        });
        if n != 0 {
            self.step(Move::Frame(n.clamp(-1, 1)));
        }
    }

    /// Moves the timeshift bar's handle to `frac` while it is dragged, previewing the keyframe
    /// there. In a recording `frac` is of the whole recording; outside the current buffer the
    /// preview is decoded from the recording's source at its keyframe.
    fn scrub_to(self, frac: f32) {
        self.scrub.set(Some(frac));
        let Some((buffer, rec)) = self.with_scene(|s| (s.buffer.clone(), s.recording.clone())) else { return };
        let Some(rec) = rec else {
            let Some(t) = self.timeline.get_untracked() else { return };
            if let Some((offset, _, _)) = timeshift::resolve_scrub_keyframe(&buffer, t.at_fraction(frac)) {
                super::scrubber().request(ScrubSource::Buffer(buffer), offset);
            }
            return;
        };
        let target_ms = recording_ms(frac, rec.probe.duration_ms);
        if recording_span_ms(&buffer, &rec).is_some_and(|(first, newest)| (first..=newest).contains(&target_ms)) {
            let elapsed = (target_ms as i64 - rec.base_elapsed_ms as i64) * SECOND / 1000;
            if let Some((offset, _, _)) = timeshift::resolve_scrub_keyframe(&buffer, elapsed) {
                super::scrubber().request(ScrubSource::Buffer(buffer), offset);
            }
        } else {
            // Keyed by 200 ms bucket, apart from buffer offsets, so pointer jitter inside one
            // keyframe's span does not queue another decode.
            let key = (1 << 63) | (target_ms / 200);
            super::scrubber().request(ScrubSource::Recording { source: rec.source, probe: rec.probe, target_ms }, key);
        }
    }

    /// The drag ended at `frac`: opens the scene there, or shows the selected frame again.
    fn scrub_end(self, frac: f32) {
        super::stop_scrub();
        self.scrub.set(None);
        if let Some(duration) = self.with_scene(|s| s.recording.as_ref().map(|r| r.probe.duration_ms)).flatten() {
            self.jump_to_recording(recording_ms(frac, duration));
        } else if let Some(t) = self.timeline.get_untracked() {
            self.jump_to(t.at_fraction(frac));
        }
        if !self.loading.get_untracked() {
            self.generation.update(|g| *g += 1);
        }
    }

    fn scrub_track(self, x: f32) {
        let frac = (x / self.track_w.get().max(1.)).clamp(0., 1.);
        if let Some(index) = self.with_scene(|s| fraction_to_index(frac, s.len())) {
            self.select(index);
        }
    }

    fn run_key(self, key: Key) {
        match key {
            Key::PrevFrame => self.step(Move::Frame(-1)),
            Key::NextFrame => self.step(Move::Frame(1)),
            Key::BackSecond => self.step(Move::Second(-1)),
            Key::ForwardSecond => self.step(Move::Second(1)),
            Key::SaveFrame => self.run(Job::save, "保存中..."),
            Key::CopyFrame => self.run(Job::copy, "コピー中..."),
            Key::CloseCapture => windows::close(KIND),
            Key::CaptureLive => core().send(crate::core::Msg::CaptureImmediate),
            Key::SceneBack => self.jump_step(false, -1),
            Key::SceneForward => self.jump_step(false, 1),
            Key::TimeshiftBack => self.jump_step(true, -1),
            Key::TimeshiftForward => self.jump_step(true, 1),
            _ => {}
        }
    }
}

#[component]
pub fn Capture() -> impl IntoElement {
    let cap = Cap {
        scene: stored(None),
        generation: signal(0),
        selected: signal(0),
        settings: signal(core().settings()),
        note: signal(None),
        busy: signal(false),
        loading: signal(false),
        thumbs: signal(Rc::new(Vec::new())),
        timeline: signal(None),
        pending: signal(None),
        pending_ms: signal(None),
        scrub: signal(None),
        track_w: stored(1.),
        bar_w: stored(1.),
        controls_w: signal(1140.),
        wheel: stored(0.),
        filters_changed: stored(None),
        #[cfg(feature = "js")]
        plugins: signal(crate::plugins::drawer::listing()),
        #[cfg(feature = "js")]
        drawer: signal(false),
    };
    cap.take_scene();
    on_host_event("scene", move |_| cap.take_scene());
    on_host_event("core", move |_| {
        let next = core().settings();
        if !cap.settings.with_untracked(|v| std::sync::Arc::ptr_eq(v, &next)) {
            cap.settings.set(next);
        }
    });
    on_host_event("note", move |e| {
        cap.note.set(e[0].as_str().map(str::to_owned));
        if e[1].as_bool() == Some(true) {
            cap.busy.set(false);
        } else {
            cap.loading.set(false);
            cap.pending.set(None);
            cap.pending_ms.set(None);
            cap.generation.update(|g| *g += 1);
        }
    });
    set_interval(Duration::from_secs(1), move || {
        let selected = cap.selected.get_untracked();
        let t = cap.with_scene(|s| s.timeline(selected)).flatten();
        if t != cap.timeline.get_untracked() {
            cap.timeline.set(t);
        }
    });
    set_interval(Duration::from_millis(200), move || {
        if let Some(p) = preview() {
            p.refresh();
        }
        let settled = cap.filters_changed.get().is_some_and(|t| t.elapsed() >= REFILTER_SETTLE);
        if settled && cap.with_scene(|s| s.filters != core().filter_generation()) == Some(true) {
            cap.filters_changed.replace(None);
            cap.refilter_session();
        }
    });
    #[cfg(feature = "js")]
    on_host_event("plugins", move |_| {
        let next = crate::plugins::drawer::listing();
        if *cap.plugins.get_untracked() != *next {
            cap.plugins.set(next);
        }
    });
    #[cfg(feature = "js")]
    on_host_event("image", move |_| cap.answer_image());
    // A request sent while the window was still loading found no listener.
    #[cfg(feature = "js")]
    if super::images_waiting() {
        cap.answer_image();
    }
    #[cfg(feature = "js")]
    let drawer = {
        let open = computed(move || cap.drawer.get());
        crate::plugins::drawer::Drawer::new(Place::Capture, cap.plugins, open, move |on| cap.drawer.set(on))
    };
    on_host_event("run", move |e| {
        if let Ok(key) = serde_json::from_value::<Key>(e.clone()) {
            cap.run_key(key);
        }
    });
    on_host_event("select", move |e| {
        let count = cap.with_scene(|s| s.session.frames.len()).unwrap_or_default();
        if let Some(index) = e.as_u64().map(|i| i as usize).filter(|i| *i < count) {
            cap.select(index);
        }
    });
    // A plugin's `seekCapture`: a recording time in ms, or a timeshift time while live.
    on_host_event("seek", move |e| {
        let Some(position_ms) = e.as_f64().filter(|v| v.is_finite()) else { return };
        if cap.with_scene(|s| s.recording.is_some()) == Some(true) {
            cap.jump_to_recording(position_ms.max(0.) as u64);
        } else if let Some(t) = cap.timeline.get_untracked() {
            cap.jump_to(((position_ms * 90.) as i64).clamp(t.oldest, t.live));
        }
    });

    let caption_mode = cap.read(|s| s.capture_caption_mode);
    let font = cap.read(|s| effective_caption_font(s).map(str::to_owned));
    let overlay = move |s: &Scene, selected: usize| {
        let show_caption = caption_mode.get_untracked() != CaptureCaptionMode::None;
        s.caption(selected).filter(|_| show_caption).map(|c| (c, font.get_untracked()))
    };
    on_host_event("filters", move |_| {
        cap.filters_changed.replace(Some(Instant::now()));
        let selected = cap.selected.get_untracked();
        cap.with_scene(|s| super::refilter::request(s.buffer.clone(), s.target(selected), overlay(s, selected)));
    });
    effect(move || {
        cap.generation.get();
        let selected = cap.selected.get();
        let _ = (caption_mode.get(), font.get());
        #[cfg(feature = "js")]
        super::set_selection(cap.with_scene(|s| s.selection(selected)));
        let Some(p) = preview() else { return };
        super::refilter::cancel();
        cap.with_scene(|s| p.show(&s.session.frames[selected], overlay(s, selected)));
        let t = cap.with_scene(|s| s.timeline(selected)).flatten();
        cap.timeline.set(t);
    });
    let keys = cap.read(bindings);

    crate::theme::with_ui_font(view())
        .size_full()
        .bg(c(BG))
        .on_mouse_up(move |e: &MouseEvent| {
            if let Some(key) = keys.with_untracked(|k| crate::keys::mouse_up(k, e)) {
                cap.run_key(key);
            }
        })
        .child(dynamic(move || {
            keys.with(|k| crate::keys::bind(k, move |key| cap.run_key(key)));
            view()
        }))
        .child(top_bar(cap))
        .child(
            view()
                .flex_1()
                .min_h(px(0.))
                .flex_row()
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            view()
                                .flex_1()
                                .min_h(px(0.))
                                .p(px(10.))
                                .on_wheel(move |e: &WheelEvent| cap.wheel(e))
                                .child(native(super::preview::NAME).size_full()),
                        )
                        .child(controls(cap, caption_mode)),
                )
                .child(side(
                    cap,
                    #[cfg(feature = "js")]
                    drawer,
                )),
        )
}

/// The plugin panel drawer on the right, while it is open.
#[cfg(feature = "js")]
fn side(cap: Cap, drawer: crate::plugins::drawer::Drawer) -> AnyElement {
    when(
        move || cap.drawer.get(),
        move || {
            view()
                .flex_none()
                .w(px(crate::plugins::CAPTURE_BODY.width as f32))
                .bg(c(0x0B0C10F2))
                .border_l_1()
                .border_color(c(BORDER))
                .child(drawer.header(move || cap.drawer.set(false)))
                .child(drawer.body())
        },
    )
    .into_element()
}

#[cfg(not(feature = "js"))]
fn side(_cap: Cap) -> Option<View> {
    None
}

/// Opens the plugin panel drawer, while an enabled plugin has a capture panel.
#[cfg(feature = "js")]
fn drawer_button(cap: Cap) -> AnyElement {
    when(
        move || cap.plugins.with(|l| !l.panels(Place::Capture).is_empty()),
        move || icon_button(28., || Icon::Plugin, move || cap.drawer.get(), move || cap.drawer.update(|o| *o = !*o)),
    )
    .into_element()
}

#[cfg(not(feature = "js"))]
fn drawer_button(_cap: Cap) -> Option<View> {
    None
}

fn info(cap: Cap) -> Memo<Info> {
    computed(move || {
        cap.generation.get();
        let selected = cap.selected.get();
        cap.with_scene(|s| s.info(selected)).unwrap_or_default()
    })
}

fn top_bar(cap: Cap) -> View {
    let subtitle = computed(move || {
        cap.generation.get();
        cap.with_scene(|s| match (&s.meta.service, &s.meta.program) {
            (Some(s), Some(p)) => format!("{s}  ·  {p}"),
            (Some(s), None) => s.clone(),
            (None, Some(p)) => p.clone(),
            (None, None) => String::new(),
        })
        .unwrap_or_default()
    });
    windows::moves_window(view(), super::KIND)
        .flex_none()
        .flex_row()
        .h(px(44.))
        .pl(px(TRAFFIC_LIGHTS))
        .pr(px(14.))
        .gap(px(10.))
        .items_center()
        .bg(c(0x0B0C10E6))
        .border_b_1()
        .border_color(c(BORDER))
        .child(icon(Icon::Camera, 16., ACCENT))
        .child(text("キャプチャ").flex_none().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
        .child(text(move || subtitle.get()).flex_1().min_w_0().truncate().text_size(px(SMALL)).text_color(c(TEXT_2)))
        .child(when(move || cap.loading.get(), || pill("読み込み中...", ACCENT, ACCENT_SOFT, false)))
        .child(dynamic(move || {
            cap.note.get().map(|n| {
                let color = if n.contains("失敗") { WARN } else { ACCENT };
                text(n).flex_shrink(1.).min_w_0().max_w(px(360.)).truncate().text_size(px(SMALL)).text_color(c(color))
            })
        }))
        .child(drawer_button(cap))
        .child(icon_button(28., || Icon::Settings, || false, || crate::settings::open(core().clone(), Category::Capture)))
        .child((!cfg!(windows)).then(|| icon_button(28., || Icon::Close, || false, || windows::close(KIND))))
}

fn pill(label: impl Into<SharedString>, color: u32, bg: u32, medium: bool) -> View {
    view().flex_none().px(px(8.)).py(px(3.)).rounded_full().bg(c(bg)).child(
        text(label.into())
            .text_size(px(CAPTION))
            .font_weight(if medium { FontWeight::MEDIUM } else { FontWeight::NORMAL })
            .text_color(c(color)),
    )
}

fn controls(cap: Cap, caption_mode: Memo<CaptureCaptionMode>) -> View {
    view()
        .on_layout(move |b: &Bounds<Points>| {
            let w = b.size.width.0;
            if w > 1. && (w - cap.controls_w.get_untracked()).abs() > 0.5 {
                cap.controls_w.set(w);
            }
            println!("capture: controls y={} h={}", b.origin.y.0, b.size.height.0);
        })
        .flex_none()
        .px(px(16.))
        .pt(px(8.))
        .pb(px(12.))
        .gap(px(8.))
        .bg(c(0x0B0C10F2))
        .border_t_1()
        .border_color(c(BORDER))
        .child(when(
            move || {
                cap.generation.get();
                cap.timeline.with(Option::is_some) || cap.with_scene(|s| s.recording.is_some()) == Some(true)
            },
            move || timeshift_bar(cap),
        ))
        .child(view().gap(px(4.)).child(ruler(cap)).child(filmstrip(cap)))
        .child(bottom_bar(cap, caption_mode))
}

fn timeshift_bar(cap: Cap) -> View {
    // (oldest fraction, at fraction, label): of the whole recording when the scene has one, of
    // the timeshift buffer while live.
    let fractions = computed(move || {
        cap.generation.get();
        let selected = cap.selected.get();
        if let Some((pos, duration)) = cap.with_scene(|s| s.position_ms(selected)).flatten() {
            let shown = cap.scrub.get().map(|f| recording_ms(f, duration)).or_else(|| cap.pending_ms.get()).unwrap_or(pos).min(duration);
            return Some((0., (shown as f64 / duration.max(1) as f64) as f32, position_label(shown, duration)));
        }
        let t = cap.timeline.get()?;
        let at = cap.scrub.get().or_else(|| cap.pending.get().map(|e| t.fraction(e))).unwrap_or_else(|| t.fraction(t.at));
        let behind = match (cap.scrub.get(), cap.pending.get()) {
            (Some(f), _) => t.live - t.at_fraction(f),
            (None, Some(e)) => (t.live - e).max(0),
            (None, None) => t.behind(),
        };
        Some((t.fraction(t.oldest), at, if behind < 2 * SECOND { "LIVE付近".to_owned() } else { timeshift::behind_label(behind) }))
    });
    // A recording's CM spans (drawn under the played part) and chapter starts (drawn over it), as
    // fractions of its duration.
    let marks = computed(move || {
        cap.generation.get();
        cap.with_scene(|s| {
            let Some(rec) = &s.recording else { return (Vec::new(), Vec::new()) };
            let duration = rec.probe.duration_ms;
            let frac = |ms: u64| (ms as f64 / duration.max(1) as f64).clamp(0., 1.) as f32;
            let cms = rec.chapters.iter().filter(|ch| ch.kind == CoreChapterKind::Commercial).map(|ch| (frac(ch.start_ms), frac(ch.end_ms.unwrap_or(duration)))).collect::<Vec<_>>();
            let ticks = rec.chapters.iter().filter(|ch| ch.start_ms > 0 && ch.start_ms < duration).map(|ch| frac(ch.start_ms)).collect::<Vec<_>>();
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
                    marks.with(|(cms, _)| cms.iter().map(|&(a, b)| view().absolute().top(px(0.)).bottom(px(0.)).bg(c((WARN & 0xFFFFFF00) | 0x59)).style_with(move |s| s.left(relative(a)).w(relative((b - a).max(0.))))).collect::<Vec<_>>())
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
                    marks.with(|(_, ticks)| ticks.iter().map(|&a| view().absolute().top(px(-3.)).bottom(px(-3.)).w(px(2.)).translate_x(relative(-0.5)).rounded_full().bg(c(0xFFFFFFE6)).style_with(move |s| s.left(relative(a)))).collect::<Vec<_>>())
                })),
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
    view()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .opacity(move || if cap.loading.get() { 0.6_f32 } else { 1.0 })
        .child(view().flex_row().gap(px(2.)).child(jump(Icon::ChevronsLeft, true, -1)).child(jump(Icon::ChevronLeft, false, -1)))
        .child(bar)
        .child(text(label).flex_none().min_w(px(54.)).tabular_nums().text_size(px(CAPTION)).text_color(c(TEXT_2)))
        .child(view().flex_row().gap(px(2.)).child(jump(Icon::ChevronRight, false, 1)).child(jump(Icon::ChevronsRight, true, 1)))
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

/// The time in ms at fraction `frac` of a recording `duration_ms` long.
fn recording_ms(frac: f32, duration_ms: u64) -> u64 {
    (f64::from(frac.clamp(0., 1.)) * duration_ms as f64).round() as u64
}

/// A scene step: the span of a decoded session, both sides of the selected frame.
fn scene_step(settings: &Settings) -> i64 {
    i64::from(settings.clamped_capture_window_ms()) * (SECOND / 1000) * 2
}

fn ruler(cap: Cap) -> View {
    let info = info(cap);
    let origin = computed(move || info.with(|i| index_to_fraction(i.origin, i.total)));
    view()
        .flex_row()
        .h(px(18.))
        .items_center()
        .justify_between()
        .child(text(move || format_ruler_time(info.with(|i| i.first))).text_size(px(CAPTION)).text_color(c(TEXT_3)))
        .child(when(
            move || (0.12..0.88).contains(&origin.get()),
            move || {
                view()
                    .absolute()
                    .top(px(0.))
                    .bottom(px(0.))
                    .w(px(32.))
                    .translate_x(relative(-0.5))
                    .items_center()
                    .justify_center()
                    .style_with(move |s| s.left(relative(origin.get())))
                    .child(text("0.0s").text_size(px(CAPTION)).text_color(c(TEXT_2)))
            },
        ))
        .child(text(move || format_ruler_time(info.with(|i| i.last))).text_size(px(CAPTION)).text_color(c(TEXT_3)))
}

fn filmstrip(cap: Cap) -> View {
    let info = info(cap);
    let playhead = computed(move || info.with(|i| index_to_fraction(i.index, i.total)));
    let origin = computed(move || info.with(|i| index_to_fraction(i.origin, i.total)));
    let tiles = dynamic(move || {
        let thumbs = cap.thumbs.get();
        let count = thumbs.len();
        thumbs
            .iter()
            .enumerate()
            .map(|(slot, src)| {
                let tile = view().flex_1().h_full().overflow_hidden().child(image(src.clone()).w_full().h_full().object_fit(ResizeMode::Stretch));
                if slot + 1 < count { tile.border_r_1().border_color(c(0x00000044)) } else { tile }
            })
            .collect::<Vec<_>>()
    });
    view()
        .h(px(64.))
        .cursor(Cursor::ColResize)
        .on_layout(move |b: &Bounds<Points>| {
            cap.track_w.replace(b.size.width.0);
        })
        .pointer_events(PointerEvents::BoxOnly)
        .claim_touches(TouchClaim::on_start())
        .keep_touches(true)
        .on_responder_grant(move |e: &ResponderEvent| cap.scrub_track(e.location.x.0))
        .on_responder_move(move |e: &ResponderEvent| cap.scrub_track(e.location.x.0))
        .on_wheel(move |e: &WheelEvent| cap.wheel(e))
        .child(
            view()
                .absolute()
                .inset_0()
                .flex_row()
                .rounded(px(6.))
                .overflow_hidden()
                .bg(c(0x12131AFF))
                .border_1()
                .border_color(c(BORDER))
                .child(tiles),
        )
        .child(view().absolute().top(px(-2.)).bottom(px(-2.)).w(px(1.5)).translate_x(relative(-0.5)).bg(c(0xFFFFFF66)).style_with(move |s| s.left(relative(origin.get()))))
        .child(
            view()
                .absolute()
                .top(px(-5.))
                .bottom(px(-4.))
                .w(px(2.))
                .translate_x(relative(-0.5))
                .bg(c(ACCENT))
                .style_with(move |s| s.left(relative(playhead.get())))
                .child(view().absolute().top(px(-2.)).left(px(-5.)).w(px(12.)).h(px(10.)).rounded(px(3.)).bg(c(ACCENT))),
        )
}

fn bottom_bar(cap: Cap, caption_mode: Memo<CaptureCaptionMode>) -> View {
    let info = info(cap);
    let format = cap.read(|s| Format::from(s.format).extension().to_uppercase());
    let copy_on_save = cap.read(|s| s.copy_on_save);
    let pills = dynamic(move || {
        let i = info.get();
        let rel_color = if i.rel == 0 { TEXT_2 } else { ACCENT };
        view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(pill(format!("{} / {}", i.index + 1, i.total), TEXT, FILL, false))
            .child(pill(format_rel_time(i.rel), rel_color, FILL, true))
            .child(pill(format!("PTS {}", i.pts), TEXT_2, FILL, false))
            .child(pill(format.get(), TEXT_2, FILL, false))
            .child(i.caption_here.then(|| pill("字幕あり", ACCENT, ACCENT_SOFT, true)))
    });
    let actions = dynamic(move || {
        let busy = cap.busy.get();
        let mode = caption_mode.get();
        let (any_captions, caption_here) = info.with(|i| (i.any_captions, i.caption_here));
        let show_modes = any_captions || mode != CaptureCaptionMode::None;
        let copy_save = copy_on_save.get();
        let save_label = if copy_save { "保存してコピー" } else { "保存" };
        let inner_w = (cap.controls_w.get() - 32.).max(0.);
        let pills_w = if caption_here { 340. } else { 270. };
        let toggle_w = if show_modes { 172. } else { 0. };
        let pinned_w = if copy_save { 242. } else { 184. };
        let plugin_budget = capture_plugin_budget(inner_w, pills_w, toggle_w, pinned_w);
        let pinned = view()
            .flex_none()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(button("コピーのみ", Some(Icon::Copy), false, move || cap.run(Job::copy, "コピー中...")).opacity(if busy { 0.5 } else { 1.0 }))
            .child(button(save_label, Some(Icon::Save), true, move || cap.run(Job::save, "保存中...")).opacity(if busy { 0.5 } else { 1.0 }));
        view()
            .ml(nsh_core::geometry::auto())
            .flex_row()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(px(8.))
            .child(show_modes.then(|| caption_toggle(mode)))
            .child(plugin_buttons(cap, busy, plugin_budget))
            .child(pinned)
    });
    view().flex_row().flex_wrap().items_center().gap(px(12.)).child(pills).child(actions)
}

const MAX_CAPTURE_PLUGIN_BTN_W: f32 = 140.;
const CAPTURE_BTN_GAP: f32 = 8.;
const CAPTURE_OVERFLOW_W: f32 = 34.;

fn capture_plugin_budget(inner_w: f32, pills_w: f32, toggle_w: f32, pinned_w: f32) -> f32 {
    let toggle_span = if toggle_w > 0. { toggle_w + CAPTURE_BTN_GAP } else { 0. };
    let one_row_fixed = pills_w + 12. + toggle_span + pinned_w;
    if inner_w >= one_row_fixed + CAPTURE_OVERFLOW_W + CAPTURE_BTN_GAP {
        return inner_w - one_row_fixed - CAPTURE_BTN_GAP;
    }
    let actions_row_fixed = toggle_span + pinned_w;
    if inner_w >= actions_row_fixed + CAPTURE_OVERFLOW_W + CAPTURE_BTN_GAP {
        return inner_w - actions_row_fixed - CAPTURE_BTN_GAP;
    }
    (inner_w - pinned_w - CAPTURE_BTN_GAP).max(CAPTURE_OVERFLOW_W)
}

/// The enabled plugins' capture buttons, kept to one row with an overflow menu when needed.
#[cfg(feature = "js")]
fn plugin_buttons(cap: Cap, busy: bool, budget: f32) -> Option<View> {
    let buttons = cap.plugins.with(|l| l.buttons(Place::Capture));
    if buttons.is_empty() {
        return None;
    }
    let widths: Vec<f32> = buttons
        .iter()
        .map(|(_, spec)| estimate_item_width(&spec.label, BODY, 14., MAX_CAPTURE_PLUGIN_BTN_W))
        .collect();
    let (visible, overflow) = fit_indices(&widths, budget, CAPTURE_BTN_GAP, CAPTURE_OVERFLOW_W, None);
    let mut row = view().flex_none().flex_row().items_center().gap(px(CAPTURE_BTN_GAP));
    for &idx in &visible {
        let (plugin, spec) = buttons[idx].clone();
        let label = spec.label.clone();
        row = row.child(
            capped_button(&label, MAX_CAPTURE_PLUGIN_BTN_W, move || cap.press(plugin.clone(), spec.clone()))
                .opacity(if busy { 0.5 } else { 1.0 }),
        );
    }
    if overflow {
        let hidden: Vec<_> = buttons
            .into_iter()
            .enumerate()
            .filter(|(idx, _)| !visible.contains(idx))
            .map(|(_, item)| item)
            .collect();
        row = row.child(overflow_button(CAPTURE_OVERFLOW_W, true, move |e| {
            let mut menu = Vec::new();
            let mut last_plugin: Option<&str> = None;
            for (plugin, spec) in &hidden {
                if let Some(prev) = last_plugin
                    && prev != plugin
                {
                    menu.push(nsh_core::element::desktop::MenuItem::separator());
                }
                last_plugin = Some(plugin.as_str());
                let (plugin, spec) = (plugin.clone(), spec.clone());
                menu.push(
                    nsh_core::element::desktop::MenuItem::new(&spec.label)
                        .disabled(busy)
                        .on_select(move || cap.press(plugin.clone(), spec.clone())),
                );
            }
            popup_at_press(menu, e, CAPTURE_OVERFLOW_W);
        }));
    }
    Some(row)
}

#[cfg(not(feature = "js"))]
fn plugin_buttons(_cap: Cap, _busy: bool, _budget: f32) -> Option<View> {
    None
}

/// The compact segmented control for `capture_caption_mode`.
fn caption_toggle(current: CaptureCaptionMode) -> View {
    view().flex_none().flex_row().p(px(2.)).gap(px(2.)).rounded(px(R_MD - 2.)).bg(c(FILL)).child(
        CAPTION_MODES
            .into_iter()
            .map(|(mode, label)| {
                let selected = mode == current;
                view()
                    .h(px(22.))
                    .px(px(8.))
                    .justify_center()
                    .rounded(px(R_MD - 4.))
                    .bg(c(if selected { FILL_ACTIVE } else { 0x00000000 }))
                    .cursor(Cursor::Pointer)
                    .on_press(move || {
                        println!("capture: caption mode {mode:?}");
                        core().edit(true, move |s| s.capture_caption_mode = mode);
                    })
                    .child(
                        text(label)
                            .text_size(px(CAPTION))
                            .font_weight(if selected { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                            .text_color(c(if selected { TEXT } else { TEXT_2 })),
                    )
            })
            .collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_plugin_budget_stays_positive_on_narrow_and_wide_windows() {
        let wide = capture_plugin_budget(1108., 340., 172., 242.);
        assert!(wide > 300., "wide capture bar leaves room for inline plugin buttons: {wide}");

        let narrow_with_drawer = capture_plugin_budget(388., 340., 172., 242.);
        assert!(narrow_with_drawer >= CAPTURE_OVERFLOW_W, "narrow bar keeps room for overflow menu button: {narrow_with_drawer}");
    }
}
