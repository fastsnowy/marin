//! The library window: recordings (local `.ts` files, EPGStation, KonomiTV) and captures, grouped
//! by series in a two-pane browser. One instance; it opens on the recordings.
//!
//! Folders are scanned and the recorders asked on background threads, whose results come back as
//! the `loaded` event; the window groups and filters what came back (`marin_player_core::library`).
//! Lists are virtualized, so only the rows on screen exist and only they ask for thumbnails.

mod model;
mod rows;
mod thumbs;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use marin_core::title::series_key;
use marin_player_core::library::{
    CaptureEntry, RecordingEntry, RecordingSource, RecordingSourceFilter, RecordingTarget, SeriesGroup, all_items, group_by_series, scan_captures,
    scan_local_recordings, sources_label,
};
use marin_player_core::player::Command;
use marin_source::RecordedProgram;
use nsh_core::JsonValue;
use nsh_core::prelude::*;
use nsh_engine::{HostChannel, Root};

use crate::core::CoreHandle;
use crate::icons::Icon;
use crate::kit::{button, icon_button, segmented, text_input};
use crate::theme::{BODY, BORDER, CAPTION, SMALL, TEXT, TEXT_2, TEXT_3, TITLE, WARN, c};
use crate::windows::{self, AppView, Screen, WindowSpec};
use model::{Job, Model, Sources, Tab};
use thumbs::{Cache, Lookup, Thumb, ThumbKey};

const KIND: &str = "library";
const WINDOW_BG: u32 = 0x16171CFF;
const BAR_BG: u32 = 0x111217FF;
const BAR_H: f32 = 44.;
const SERIES_PANE_W: f32 = 260.;
const CONTENT_PAD: f32 = 20.;
/// Remote recordings asked for in one go.
pub(crate) const REMOTE_LIMIT: usize = 200;

/// What a background scan or fetch brought back, with the generation it was started with.
enum Loaded {
    Local(u64, Vec<RecordingEntry>),
    Captures(u64, Vec<CaptureEntry>),
    Remote(RecordingSource, u64, Result<Vec<RecordedProgram>, String>),
    /// A capture's image as a `data:` URI, read for the clipboard.
    ToCopy(PathBuf, Result<String, String>),
}

struct Context {
    core: CoreHandle,
    host: HostChannel,
    inbox: Arc<Mutex<Vec<Loaded>>>,
    thumbs: Arc<Mutex<Cache<ThumbKey, Thumb>>>,
}

static CONTEXT: Mutex<Option<Context>> = Mutex::new(None);

fn with_context<R>(f: impl FnOnce(&Context) -> R) -> R {
    f(CONTEXT.lock().unwrap().as_ref().expect("set on load"))
}

/// Opens the library, or brings the open one forward as it is. From any thread.
pub fn open(core: CoreHandle) {
    windows::on_main(move || {
        if !windows::raise(KIND) {
            println!("library: open");
            windows::open(LibraryScreen { core });
        }
    });
}

struct LibraryScreen {
    core: CoreHandle,
}

impl Screen for LibraryScreen {
    fn spec(&self) -> WindowSpec {
        WindowSpec { kind: KIND, title: "ライブラリ".into(), size: (1120., 700.), min_size: (760., 480.), keeps_app: false, hidden_title: true, standard_title_bar: false, own_caption: false }
    }

    fn load(&self, view: &AppView, host: &HostChannel) {
        *CONTEXT.lock().unwrap() = Some(Context {
            core: self.core.clone(),
            host: host.clone(),
            inbox: Arc::default(),
            thumbs: Arc::new(Mutex::new(Cache::new(thumbs::CACHE_CAP))),
        });
        let events = host.clone();
        self.core.subscribe_keyed(KIND, move || {
            let _ = events.send("core", JsonValue::Null);
        });
        view.load(Root::of::<LibraryRoot>().into());
    }

    fn closed(&self) {
        println!("library: closed");
        self.core.unsubscribe(KIND);
        if let Some(context) = CONTEXT.lock().unwrap().take() {
            context.thumbs.lock().unwrap().clear();
        }
    }
}

/// Hands a background thread's result to the window as the `loaded` event.
fn deliver() -> impl FnOnce(Loaded) + Send + 'static {
    let (host, inbox) = with_context(|c| (c.host.clone(), c.inbox.clone()));
    move |loaded| {
        inbox.lock().unwrap().push(loaded);
        let _ = host.send("loaded", JsonValue::Null);
    }
}

/// Starts `job` on a thread of its own; its result comes back as the `loaded` event.
fn run(job: Job) {
    let core = with_context(|c| c.core.clone());
    let deliver = deliver();
    match job {
        Job::ScanLocal(generation, dir) => {
            std::thread::spawn(move || {
                let mut found = scan_local_recordings(&dir);
                crate::plugins::titles::apply_to_recordings(&mut found);
                println!("library: local recordings={}", found.len());
                deliver(Loaded::Local(generation, found));
            });
        }
        Job::ScanCaptures(generation, dir) => {
            std::thread::spawn(move || {
                let mut found = scan_captures(&dir);
                crate::plugins::titles::apply_to_captures(&mut found);
                println!("library: captures={}", found.len());
                deliver(Loaded::Captures(generation, found));
            });
        }
        Job::Fetch(source, generation) => {
            let Some(client) = client_for(&core, source) else {
                deliver(Loaded::Remote(source, generation, Err(format!("{} の URL が不正です", source.label()))));
                return;
            };
            std::thread::spawn(move || {
                let mut result = marin_player_core::tokio_runtime().block_on(client.recorded(REMOTE_LIMIT, 0)).map_err(|e| {
                    eprintln!("marin: library: {}: {e}", source.label());
                    format!("{} に接続できません", source.label())
                });
                if let Ok(programs) = &mut result {
                    crate::plugins::titles::apply_to_programs(programs);
                }
                println!("library: {} recordings={}", source.label(), result.as_ref().map_or(0, Vec::len));
                deliver(Loaded::Remote(source, generation, result));
            });
        }
    }
}

/// The client for a server's recordings, when it is set up and its URL is valid.
fn client_for(core: &CoreHandle, source: RecordingSource) -> Option<marin_source::RecorderClient> {
    let view = core.settings();
    match source {
        RecordingSource::KonomiTv => view.settings.konomitv_client(),
        RecordingSource::EpgStation => view.settings.epgstation_client(),
        RecordingSource::Local => None,
    }
}

/// The thumbnail of `key` if it is decoded; otherwise asks for it and starts decoders.
fn thumbnail(key: &ThumbKey) -> Option<Thumb> {
    let (cache, core, host) = with_context(|c| (c.thumbs.clone(), c.core.clone(), c.host.clone()));
    let lookup = cache.lock().unwrap().get(key);
    if lookup == Lookup::Pending {
        let workers = cache.lock().unwrap().start_workers(thumbs::WORKERS);
        for _ in 0..workers {
            let (cache, core, host) = (cache.clone(), core.clone(), host.clone());
            std::thread::spawn(move || {
                loop {
                    let next = cache.lock().unwrap().next_request();
                    let Some(key) = next else { break };
                    let client = match &key {
                        ThumbKey::Remote { source, .. } => client_for(&core, *source),
                        ThumbKey::LocalTs(_) => None,
                    };
                    let decoded = key.decode(client.as_ref());
                    let ok = decoded.is_some();
                    let mut cache = cache.lock().unwrap();
                    cache.insert(key, decoded);
                    println!("library: thumb ok={ok} ready={}", cache.ready());
                    drop(cache);
                    let _ = host.send("thumb", JsonValue::Null);
                }
            });
        }
    }
    match lookup {
        Lookup::Ready(thumb) => Some(thumb),
        Lookup::Failed | Lookup::Pending => None,
    }
}

/// What the content pane lists, after grouping and the search.
#[derive(Clone, Debug, PartialEq)]
struct Listing {
    groups: Rc<Vec<SeriesGroup>>,
    /// Each group's sources (録画 tab), as the series pane shows them.
    group_sources: Rc<Vec<String>>,
    /// Entries the groups kept, for "すべて".
    total: usize,
    /// The selected series, if it is still listed.
    selected: Option<String>,
    indices: Rc<Vec<usize>>,
}

/// The library window's state on the engine thread.
#[derive(Clone, Copy)]
struct State {
    tab: Signal<Tab>,
    query: Signal<String>,
    /// The selected series per tab; `None` is "すべて".
    selected: Signal<[Option<String>; 2]>,
    filter: Signal<RecordingSourceFilter>,
    sources: Signal<Sources>,
    recordings: Signal<Rc<Vec<RecordingEntry>>>,
    captures: Signal<Rc<Vec<CaptureEntry>>>,
    loading: Signal<[bool; 2]>,
    errors: Signal<Option<String>>,
    note: Signal<Option<String>>,
    thumb_tick: Signal<u64>,
    preview: Signal<Option<CaptureEntry>>,
    preview_note: Signal<Option<String>>,
    width: Signal<f32>,
    model: Stored<Model>,
    /// The window root's owner. Row menus open under it: one opened under a row would close
    /// when a scan rebuilds the list.
    owner: Owner,
}

impl State {
    /// Runs `f` on the model, starts the jobs it returns and shows what changed.
    fn update(self, f: impl FnOnce(&mut Model) -> Vec<Job>) {
        let jobs = self.model.with(f);
        for job in jobs {
            run(job);
        }
        self.publish();
    }

    fn publish(self) {
        self.model.with(|m| {
            let recordings = m.recordings();
            if self.recordings.with_untracked(|r| **r != recordings) {
                self.recordings.set(Rc::new(recordings));
            }
            self.loading.set([m.loading(Tab::Recordings), m.loading(Tab::Captures)]);
            self.errors.set(m.errors());
            self.filter.set(m.filter);
            self.sources.set(m.sources.clone());
        });
    }

    fn take_loaded(self) {
        let loaded = std::mem::take(&mut *with_context(|c| c.inbox.clone()).lock().unwrap());
        let mut captures = None;
        self.update(|m| {
            for item in loaded {
                match item {
                    Loaded::Local(generation, found) => {
                        m.local_scanned(generation, found);
                    }
                    Loaded::Captures(generation, found) => {
                        if m.captures_scanned(generation) {
                            captures = Some(found);
                        }
                    }
                    Loaded::Remote(source, generation, result) => {
                        m.fetched(source, generation, result);
                    }
                    Loaded::ToCopy(path, result) => rows::finish_copy(self, &path, result),
                }
            }
            Vec::new()
        });
        if let Some(found) = captures {
            self.captures.set(Rc::new(found));
        }
    }

    fn set_tab(self, tab: Tab) {
        if self.tab.get_untracked() != tab {
            println!("library: tab {tab:?}");
            self.tab.set(tab);
            self.note.set(None);
        }
    }

    fn select(self, series: Option<String>) {
        println!("library: series {series:?}");
        let tab = self.tab.get_untracked();
        self.selected.update(|s| s[tab.index()] = series);
    }

    fn set_filter(self, filter: RecordingSourceFilter) {
        println!("library: source filter {filter:?}");
        self.update(|m| m.set_filter(filter));
    }

    fn refresh(self) {
        let tab = self.tab.get_untracked();
        println!("library: refresh {tab:?}");
        self.note.set(None);
        if tab == Tab::Recordings {
            with_context(|c| c.thumbs.lock().unwrap().clear());
            self.thumb_tick.update(|t| *t += 1);
        }
        self.update(|m| m.refresh(tab));
    }

    fn open_folder(self) {
        let dir = self.sources.with_untracked(|s| match self.tab.get_untracked() {
            Tab::Recordings => s.record_dir.clone(),
            Tab::Captures => s.capture_dir.clone(),
        });
        match std::fs::create_dir_all(&dir) {
            Ok(()) => drop(open_path(dir)),
            Err(e) => {
                eprintln!("marin: library: {}: {e}", dir.display());
                self.note.set(Some(format!("フォルダを開けません: {e}")));
            }
        }
    }

    fn listing(self) -> Memo<Listing> {
        computed(move || {
            let tab = self.tab.get();
            let query = self.query.get();
            let wanted = self.selected.with(|s| s[tab.index()].clone());
            let (groups, all, group_sources) = match tab {
                Tab::Recordings => self.recordings.with(|items| {
                    let groups = group_by_series(&items[..], &query);
                    let sources = groups.iter().map(|g| sources_label(items, &g.items)).collect();
                    let all = all_items(&items[..], &groups);
                    (groups, all, sources)
                }),
                Tab::Captures => self.captures.with(|items| {
                    let groups = group_by_series(&items[..], &query);
                    let all = all_items(&items[..], &groups);
                    (groups, all, Vec::new())
                }),
            };
            // By key: a rescan may name the group after a newer entry spelled another way.
            let selected = wanted.and_then(|s| groups.iter().find(|g| series_key(&g.title) == series_key(&s)).map(|g| g.title.clone()));
            let indices = match &selected {
                Some(title) => groups.iter().find(|g| g.title == *title).map(|g| g.items.clone()).unwrap_or_default(),
                None => all.clone(),
            };
            Listing { total: all.len(), groups: Rc::new(groups), group_sources: Rc::new(group_sources), selected, indices: Rc::new(indices) }
        })
    }
}

/// Plays a recording in the player and brings the player forward.
fn play(entry: &RecordingEntry) {
    if !entry.playable {
        return;
    }
    println!("library: play {:?} {}", entry.source, entry.title);
    let command = match &entry.target {
        RecordingTarget::Local(path) => Command::OpenFile(path.clone()),
        RecordingTarget::Remote(program) => Command::OpenRecorded(program.clone()),
    };
    with_context(|c| c.core.command(command));
    windows::on_main(|| {
        windows::raise(crate::player::KIND);
    });
}

/// Plays a recording in a new player window, run by a marin process of its own: the player, its
/// core and the plugins are one per process.
fn play_in_new_window(st: State, entry: &RecordingEntry) {
    if !entry.playable {
        return;
    }
    println!("library: play in new window {:?} {}", entry.source, entry.title);
    let id = match &entry.target {
        RecordingTarget::Local(path) => path.display().to_string(),
        RecordingTarget::Remote(program) => program.id.clone(),
    };
    if let Err(e) = crate::start::play_in_new_process(entry.source, &id, crate::capture::out()) {
        eprintln!("marin: library: new window: {e}");
        st.note.set(Some(format!("新しいウインドウを開けません: {e}")));
    }
}

#[component]
fn LibraryRoot() -> impl IntoElement {
    let core = with_context(|c| c.core.clone());
    let sources = Sources::of(&core.settings().settings);
    let st = State {
        tab: signal(Tab::Recordings),
        query: signal(String::new()),
        selected: signal([None, None]),
        filter: signal(RecordingSourceFilter::default()),
        sources: signal(sources.clone()),
        recordings: signal(Rc::new(Vec::new())),
        captures: signal(Rc::new(Vec::new())),
        loading: signal([true, true]),
        errors: signal(None),
        note: signal(None),
        thumb_tick: signal(0),
        preview: signal(None),
        preview_note: signal(None),
        width: signal(800.),
        model: stored(Model::new(sources)),
        owner: Owner::current(),
    };
    st.update(Model::start);
    on_host_event("core", move |_| {
        let next = Sources::of(&core.settings().settings);
        if st.model.with(|m| m.sources != next) {
            println!("library: sources changed");
            st.update(|m| m.set_sources(next));
        }
    });
    on_host_event("loaded", move |_| st.take_loaded());
    on_host_event("thumb", move |_| st.thumb_tick.update(|t| *t += 1));
    on_key("escape", move |_| {
        if st.preview.get_untracked().is_some() {
            st.preview.set(None);
        } else {
            windows::close(KIND);
        }
    });

    let listing = st.listing();
    effect(move || {
        let l = listing.get();
        println!(
            "library: shown tab={:?} query={:?} series={:?} groups={} items={}",
            st.tab.get_untracked(),
            st.query.get_untracked(),
            l.selected,
            l.groups.len(),
            l.indices.len()
        );
    });

    crate::theme::with_ui_font(view())
        .size_full()
        .bg(c(WINDOW_BG))
        .child(title_bar(st))
        .child(
            view()
                .flex_1()
                .min_h(px(0.))
                .flex_row()
                .child(rows::series_pane(st, listing))
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.))
                        .h_full()
                        .on_layout(move |b: &Bounds<Points>| st.width.set(b.size.width.0))
                        .child(header(st, listing))
                        .child(dynamic(move || {
                            let tab = st.tab.get();
                            let _ = listing.with(|l| l.selected.clone());
                            match tab {
                                Tab::Recordings => rows::recordings(st, listing),
                                Tab::Captures => rows::captures(st, listing),
                            }
                        })),
                ),
        )
        .child(rows::preview(st))
}

fn title_bar(st: State) -> View {
    let bar_w = signal(1120.);
    let tabs = dynamic(move || {
        let tab = st.tab.get();
        let item = |label: &str, target: Tab| -> (String, bool, crate::kit::Action) { (label.to_owned(), tab == target, Rc::new(move || st.set_tab(target))) };
        segmented(vec![item("録画", Tab::Recordings), item("キャプチャ", Tab::Captures)]).w(px(180.))
    });
    let status = dynamic(move || {
        let tab = st.tab.get();
        let loading = st.loading.get()[tab.index()];
        let (line, warn) = model::status(loading, st.note.get().as_deref(), tab, st.errors.get().as_deref())?;
        Some(text(line).min_w_0().truncate().text_size(px(CAPTION)).text_color(c(if warn { WARN } else { TEXT_3 })))
    });
    crate::windows::moves_window(view(), KIND)
        .flex_none()
        .flex_row()
        .h(px(BAR_H))
        .pl(px(if cfg!(target_os = "macos") { 80. } else { 12. }))
        .pr(px(12.))
        .items_center()
        .gap(px(10.))
        .bg(c(BAR_BG))
        .border_b_1()
        .border_color(c(BORDER))
        .on_layout(move |b: &Bounds<Points>| {
            let w = b.size.width.0;
            if w > 1. && (w - bar_w.get_untracked()).abs() > 0.5 {
                bar_w.set(w);
            }
        })
        .child(tabs)
        .child(text("ライブラリ").flex_none().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
        .child(view().flex_1().min_w(px(0.)).child(status))
        .child(
            text_input(st.query, "シリーズ・タイトルを検索", || {})
                .style_with(move |s| s.w(px(if bar_w.get() < 860. { 164. } else { 200. })))
                .h(px(30.)),
        )
        .child(icon_button(30., || Icon::Forward, || false, move || st.refresh()))
        .child(button("フォルダを開く", Some(Icon::FolderOpen), false, move || st.open_folder()).h(px(30.)))
}

/// The pane's heading, its count and, on the 録画 tab with a server set up, the source filter.
fn header(st: State, listing: Memo<Listing>) -> View {
    let chips = dynamic(move || {
        let sources = st.sources.get();
        if st.tab.get() != Tab::Recordings || !sources.has_server() {
            return None;
        }
        let on = st.filter.get();
        let items = RecordingSourceFilter::ALL
            .into_iter()
            .filter(|f| sources.available(*f))
            .map(|f| -> (String, bool, crate::kit::Action) { (f.label().to_owned(), on == f, Rc::new(move || st.set_filter(f))) })
            .collect();
        Some(segmented(items).w(px(372.)).max_w(relative(1.0)))
    });
    let heading = view()
        .flex_1()
        .min_w(px(180.))
        .max_w(relative(1.0))
        .overflow_hidden()
        .flex_row()
        .items_baseline()
        .gap(px(10.))
        .child(
            view().flex_shrink(1.).min_w_0().overflow_hidden().child(
                text(move || listing.with(|l| l.selected.clone()).unwrap_or_else(|| "すべて".into()))
                    .min_w_0()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(px(TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(TEXT)),
            ),
        )
        .child(text(move || format!("{} 件", listing.with(|l| l.indices.len()))).flex_none().text_size(px(SMALL)).text_color(c(TEXT_3)));
    view()
        .flex_none()
        .flex_row()
        .flex_wrap()
        .px(px(CONTENT_PAD))
        .pt(px(16.))
        .pb(px(12.))
        .items_center()
        .gap(px(10.))
        .child(heading)
        .child(view().flex_none().max_w(relative(1.0)).ml(nsh_core::geometry::auto()).child(chips))
}

/// Shown instead of the rows while there are none.
fn empty(st: State) -> View {
    view()
        .flex_1()
        .py(px(80.))
        .items_center()
        .justify_center()
        .gap(px(6.))
        .child(
            text(move || {
                let tab = st.tab.get();
                match (st.loading.get()[tab.index()], tab) {
                    (true, _) => "読み込み中…",
                    (false, Tab::Recordings) => "録画がありません",
                    (false, Tab::Captures) => "キャプチャがありません",
                }
            })
            .text_size(px(BODY))
            .text_color(c(TEXT_2)),
        )
        .child(
            text(move || {
                let tab = st.tab.get();
                st.sources.with(|s| match tab {
                    Tab::Recordings => s.record_dir.display().to_string(),
                    Tab::Captures => s.capture_dir.display().to_string(),
                })
            })
            .text_size(px(CAPTION))
            .text_color(c(TEXT_3)),
        )
}
