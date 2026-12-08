//! The settings window: one instance, a sidebar of pages (the core options, then one page per
//! installed plugin), and a scrolling pane for the page picked. It reads and writes the `Prefs`
//! and `Plugins` globals and redraws when any window changes them. It never calls a `Marin`
//! method that takes a `Window`, because those must run on the player's window.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, Context, Div, Entity, ExternalPaths, FocusHandle, FontWeight, KeyDownEvent, MouseButton, Render, SharedString, Stateful, Subscription, Task,
    TitlebarOptions, WeakEntity, Window, WindowBounds, WindowHandle, WindowOptions, actions, div, point, prelude::*, px, rgba, size,
};
use marin_capture::{DEFAULT_TEMPLATE, Format, Meta, NameTemplate, Timestamp};
use marin_core::Pts90k;
use marin_plugin_host::install::UpdateStatus;
use marin_plugin_host::types::{LogLevel, ProgramInfo};
use marin_plugin_host::{Permissions, PluginId, StepRef, World};
use marin_source::{BaseUrl, RecorderClient, RecorderInfo, RecorderKind};

use crate::Marin;
use crate::enrich::{EnrichTracker, EnrichView};
use crate::icons::Icon;
use crate::keymap::{self, BindingTarget};
use crate::plugin_install::{InstallPanel, PluginUpdates};
use crate::plugin_ui::{self, PluginForms};
use crate::plugins::{self, Plugins};
use marin_player_core::plugins::Plugins as CorePlugins;
use crate::prefs::{self, Prefs};
use crate::prefs_ui::{self, CaptureFields, Probe};
use crate::{jst, record};
use crate::search::SearchField;
use crate::state::Settings;
use crate::theme::{
    self, ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, CONTENT_BG, DIVIDER, FILL, FILL_ACTIVE, FILL_HOVER, R_MD, R_SM, SIDEBAR_BG, SMALL, TEXT, TEXT_2,
    TEXT_3, TITLE, WARN,
};
use crate::timeshift;

actions!(settings, [CloseSettings]);

/// A core page of the settings window. Adding one is a variant here, its entry in `ALL`, `label`
/// and `icon`, and a render function matched in `SettingsWindow::render`. Installed plugins get
/// their pages from `Page::Plugin` instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Appearance,
    Connection,
    Playback,
    Capture,
    FileName,
    Keyboard,
    Plugins,
}

impl Category {
    const ALL: [Category; 7] = [
        Category::Appearance,
        Category::Connection,
        Category::Playback,
        Category::Capture,
        Category::FileName,
        Category::Keyboard,
        Category::Plugins,
    ];

    fn label(self) -> &'static str {
        match self {
            Category::Appearance => "外観・フォント",
            Category::Connection => "接続・録画サーバー",
            Category::Playback => "再生・タイムシフト",
            Category::Capture => "録画・キャプチャ",
            Category::FileName => "ファイル名",
            Category::Keyboard => "ホットキー",
            Category::Plugins => "プラグイン",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Category::Appearance => Icon::Image,
            Category::Connection => Icon::Network,
            Category::Playback => Icon::Play,
            Category::Capture => Icon::Camera,
            Category::FileName => Icon::FilePlus,
            Category::Keyboard => Icon::Sliders,
            Category::Plugins => Icon::Plugin,
        }
    }
}

/// What the right-hand pane shows: a core page, or the page of one installed plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Page {
    Core(Category),
    Plugin(PluginId),
}

/// Which font the open font picker sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FontTarget {
    Ui,
    Caption,
}

pub struct SettingsWindow {
    page: Page,
    focus: FocusHandle,
    /// Read for the timeshift buffer's state, never updated from here.
    marin: WeakEntity<Marin>,
    mirakurun_field: Entity<SearchField>,
    buffer_dir_field: Entity<SearchField>,
    record_dir_field: Entity<SearchField>,
    template_field: Entity<SearchField>,
    connection: Probe,
    epgstation: ServerForm,
    konomitv: ServerForm,
    capture: CaptureFields,
    /// Installed font families, read from the OS the first time the 外観 page is drawn.
    fonts: Option<Vec<SharedString>>,
    /// The OS default caption font that is installed, worked out with `fonts`.
    default_caption: Option<String>,
    font_picker: Option<FontTarget>,
    font_search: Entity<SearchField>,
    /// When set, the next key-down in the settings window becomes a binding for this target.
    recording: Option<BindingTarget>,
    plugin_forms: PluginForms,
    confirm_uninstall: Option<PluginId>,
    enrich: EnrichTracker,
    pub(crate) install: InstallPanel,
    pub(crate) updates: PluginUpdates,
    _observers: Vec<Subscription>,
    /// Redraws the playback page once a second, as the timeshift buffer fills.
    _ticker: Task<()>,
}

const SIDEBAR_W: f32 = 224.;
const TITLE_BAR_H: f32 = 44.;
const CONTENT_MAX_W: f32 = 720.;
/// The font picker lists at most this many matches; typing narrows the rest.
const FONT_LIST_LIMIT: usize = 200;
const CAPTION_PREVIEW_TEXT: &str = "「字幕フォントのプレビュー ABC 123」";

const TIMESHIFT_PRESETS: &[(u32, &str)] = &[
    (512, "512 MB (約4分)"),
    (1024, "1 GB (約8分)"),
    (2048, "2 GB (約16分)"),
    (4096, "4 GB (約32分)"),
];

const SEEK_STEP_PRESETS: &[(u32, &str)] = &[(5, "5秒"), (10, "10秒"), (15, "15秒"), (30, "30秒"), (60, "60秒")];
const CONTROLS_HIDE_PRESETS: &[(u32, &str)] = &[(1500, "1.5秒"), (2500, "2.5秒"), (5000, "5秒"), (10000, "10秒")];
/// The URL field of one recording server and its last connection test. A URL is saved only once
/// its server answers.
struct ServerForm {
    field: Entity<SearchField>,
    probe: Probe,
}

impl ServerForm {
    fn new(kind: RecorderKind, saved: Option<&str>, cx: &mut App) -> Self {
        let saved = saved.unwrap_or_default().to_owned();
        ServerForm { field: cx.new(|cx| SearchField::with_initial(saved, recorder_placeholder(kind), cx)), probe: Probe::Idle }
    }
}

const TEMPLATE_CHIPS: &[(&str, &str)] = &[
    ("{title}", "タイトル"),
    ("{work}", "作品名"),
    ("{episode}", "話数"),
    ("{program}", "番組名"),
    ("{service}", "放送局"),
    ("{time:%Y%m%d_%H%M%S}", "放送時刻"),
    ("{captured:%Y%m%d_%H%M%S}", "撮影時刻"),
    ("{pts_ms}", "PTS(ms)"),
    ("{pts}", "PTS"),
    ("/", "フォルダ"),
];

impl SettingsWindow {
    /// Opens the settings window (or brings it to front) on a specific category.
    pub fn open_category(marin: WeakEntity<Marin>, category: Category, cx: &mut App) {
        if let Some(handle) = Self::open(marin, cx) {
            let _ = handle.update(cx, |this, _, cx| this.show(category, cx));
        }
    }

    /// Opens the settings window, or brings the open one to the front.
    pub fn open(marin: WeakEntity<Marin>, cx: &mut App) -> Option<WindowHandle<SettingsWindow>> {
        if let Some(open) = cx.windows().into_iter().find_map(|w| w.downcast::<SettingsWindow>()) {
            let _ = open.update(cx, |_, window, _| window.activate_window());
            return Some(open);
        }
        let bounds = gpui::Bounds::centered(None, size(px(880.), px(620.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("設定".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(16.))),
            }),
            window_min_size: Some(size(px(680.), px(480.))),
            ..Default::default()
        };
        match cx.open_window(options, |window, cx| cx.new(|cx| SettingsWindow::new(marin, window, cx))) {
            Ok(handle) => {
                cx.activate(true);
                println!("settings: open");
                Some(handle)
            }
            Err(e) => {
                eprintln!("marin: open settings window failed: {e}");
                None
            }
        }
    }

    fn new(marin: WeakEntity<Marin>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let playing = marin.upgrade().and_then(|m| m.read(cx).live().map(|l| l.client.base().to_string()));
        let settings = prefs::get(cx);
        let mirakurun = settings.mirakurun.clone().or(playing).unwrap_or_default();
        let buffer_dir = settings.buffer_dir.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let record_dir = settings.record_dir.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let template_initial = settings.file_name_template.clone();
        let epgstation_url = settings.effective_epgstation_url().map(str::to_owned);
        let konomitv_url = settings.effective_konomitv_url().map(str::to_owned);
        let mirakurun_field = cx.new(|cx| SearchField::with_initial(mirakurun, "http://localhost:40772", cx));
        let buffer_dir_field = cx.new(|cx| SearchField::with_initial(buffer_dir, std::env::temp_dir().display().to_string(), cx));
        let record_dir_field = cx.new(|cx| SearchField::with_initial(record_dir, record::default_dir().display().to_string(), cx));
        let template_field = cx.new(|cx| SearchField::with_initial(template_initial, DEFAULT_TEMPLATE, cx));
        let epgstation = ServerForm::new(RecorderKind::EpgStation, epgstation_url.as_deref(), cx);
        let konomitv = ServerForm::new(RecorderKind::KonomiTv, konomitv_url.as_deref(), cx);
        let font_search = cx.new(|cx| SearchField::with_initial(String::new(), "フォント名で絞り込み", cx));
        let template_obs = cx.observe(&template_field, |_, field, cx| {
            let raw = field.read(cx).query().to_owned();
            if NameTemplate::parse(&raw).is_ok() {
                prefs::edit(cx, |s| s.file_name_template = raw);
            }
            cx.notify();
        });
        let font_search_obs = cx.observe(&font_search, |_, _, cx| cx.notify());
        let ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this.update(cx, |this, cx| {
                    if this.page == Page::Core(Category::Playback) {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        SettingsWindow {
            page: Page::Core(Category::Appearance),
            focus,
            marin,
            mirakurun_field,
            buffer_dir_field,
            record_dir_field,
            template_field,
            connection: Probe::Idle,
            epgstation,
            konomitv,
            capture: CaptureFields::new(cx),
            fonts: None,
            default_caption: prefs::DEFAULT_CAPTION_FONT.map(str::to_owned),
            font_picker: None,
            font_search,
            recording: None,
            plugin_forms: PluginForms::new(),
            confirm_uninstall: None,
            enrich: EnrichTracker::new(),
            install: InstallPanel::new(cx),
            updates: PluginUpdates::default(),
            _observers: vec![
                cx.observe_global::<Prefs>(|_, cx| cx.notify()),
                // Open forms show the settings of a host that is gone.
                cx.observe_global::<Plugins>(|this, cx| {
                    this.plugin_forms.clear();
                    this.confirm_uninstall = None;
                    this.updates.forget_sources();
                    if this.page == Page::Core(Category::Plugins) {
                        this.auto_check_plugin_updates(cx);
                    }
                    cx.notify();
                }),
                template_obs,
                font_search_obs,
            ],
            _ticker: ticker,
        }
    }

    pub(crate) fn show(&mut self, category: Category, cx: &mut Context<Self>) {
        self.go_to(Page::Core(category), cx);
        if category == Category::Plugins {
            self.auto_check_plugin_updates(cx);
        }
    }

    fn go_to(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page != page {
            println!("settings: page {page:?}");
            self.page = page;
            self.recording = None;
            self.font_picker = None;
            self.confirm_uninstall = None;
            cx.notify();
        }
    }

    /// After `id` is uninstalled its page has nothing to show, so go back to the plugin list.
    pub(crate) fn leave_plugin_page(&mut self, id: &PluginId, cx: &mut Context<Self>) {
        if self.page == Page::Plugin(id.clone()) {
            self.go_to(Page::Core(Category::Plugins), cx);
        }
    }

    fn on_capture_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.recording.clone() else { return };
        cx.stop_propagation();
        window.prevent_default();
        if ev.keystroke.key.is_empty() {
            return;
        }
        if ev.keystroke.key == "escape" && !ev.keystroke.modifiers.modified() {
            self.recording = None;
            cx.notify();
            return;
        }
        let raw = ev.keystroke.unparse(cx.platform_info().os);
        let defaults = match &target {
            BindingTarget::Plugin(step) => keymap::plugin_defaults(plugins::host(cx).as_deref(), step),
            BindingTarget::Command(_) => Vec::new(),
        };
        prefs::edit(cx, |s| match &target {
            BindingTarget::Command(cmd) => {
                let mut keys = keymap::effective_keys(s, *cmd);
                if !keys.contains(&raw) {
                    keys.push(raw);
                }
                keymap::set_keys(s, *cmd, keys);
            }
            BindingTarget::Plugin(step) => {
                let mut keys = keymap::effective_plugin_keys(s, step, &defaults);
                if !keys.contains(&raw) {
                    keys.push(raw);
                }
                keymap::set_plugin_keys(s, step.clone(), keys, &defaults);
            }
        });
        self.recording = None;
        cx.notify();
    }

    /// Tests the URL in the field and saves it once it answers; the player then switches to it.
    /// An empty field forgets the saved Mirakurun.
    fn apply_connection(&mut self, cx: &mut Context<Self>) {
        if matches!(self.connection, Probe::Running) {
            return;
        }
        let url = self.mirakurun_field.read(cx).query().trim().to_owned();
        if url.is_empty() {
            prefs::edit(cx, |s| s.mirakurun = None);
            self.connection = Probe::Done(Ok("接続設定をクリアしました".into()));
            return;
        }
        if let Err(e) = BaseUrl::parse(&url) {
            self.connection = Probe::Done(Err(format!("URLが不正です: {e}")));
            return;
        }
        self.connection = Probe::Running;
        let probe = cx.background_executor().spawn({
            let url = url.clone();
            async move { crate::probe_mirakurun(&url) }
        });
        cx.spawn(async move |this, cx| {
            let result = probe.await;
            let _ = this.update(cx, |this, cx| {
                this.connection = Probe::Done(match result {
                    Ok(services) => {
                        prefs::edit(cx, |s| s.mirakurun = Some(url));
                        Ok(format!("接続しました（テレビ {services} サービス）"))
                    }
                    Err(e) => Err(format!("接続エラー: {e}")),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn server_mut(&mut self, kind: RecorderKind) -> &mut ServerForm {
        match kind {
            RecorderKind::KonomiTv => &mut self.konomitv,
            _ => &mut self.epgstation,
        }
    }

    /// Asks the server for its version off the UI thread and saves its URL once it answers.
    fn apply_server(&mut self, kind: RecorderKind, cx: &mut Context<Self>) {
        let form = self.server_mut(kind);
        if matches!(form.probe, Probe::Running) {
            return;
        }
        let url = form.field.read(cx).query().trim().to_owned();
        let form = self.server_mut(kind);
        if url.is_empty() {
            form.probe = Probe::Done(Err("URL を入力してください".into()));
            return;
        }
        let client = match RecorderClient::new(kind, &url) {
            Ok(client) => client,
            Err(e) => {
                form.probe = Probe::Done(Err(format!("URLが不正です: {e}")));
                return;
            }
        };
        form.probe = Probe::Running;
        cx.notify();
        let probe = cx.background_executor().spawn(async move { crate::tokio_runtime().block_on(client.probe()) });
        cx.spawn(async move |this, cx| {
            let result = probe.await;
            let _ = this.update(cx, |this, cx| {
                let probe = match result {
                    Ok(info) => {
                        prefs::edit(cx, |s| set_server_url(s, kind, Some(url)));
                        Ok(recorder_connected_label(&info))
                    }
                    Err(e) => Err(format!("接続エラー: {e}")),
                };
                this.server_mut(kind).probe = Probe::Done(probe);
                cx.notify();
            });
        })
        .detach();
    }

    /// Forgets the server's URL; the field keeps the text so it can be applied again.
    fn clear_server(&mut self, kind: RecorderKind, cx: &mut Context<Self>) {
        prefs::edit(cx, |s| set_server_url(s, kind, None));
        self.server_mut(kind).probe = Probe::Done(Ok(format!("{} の設定を解除しました", recorder_name(kind))));
        cx.notify();
    }

    fn toggle_font_picker(&mut self, target: FontTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.font_picker == Some(target) {
            self.font_picker = None;
        } else {
            self.font_picker = Some(target);
            self.font_search.update(cx, |f, cx| f.set_text("", cx));
            let handle = self.font_search.read(cx).focus_handle();
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let updates = self.updates.available_count();
        let core = Category::ALL.into_iter().map(|category| {
            nav_item(("settings-category", category as usize), category.icon(), category.label(), self.page == Page::Core(category), category == Category::Plugins && updates > 0)
                .on_click(cx.listener(move |this, _, _, cx| this.show(category, cx)))
        });
        let manifests: Vec<plugins::PluginView> = plugins::host(cx).map(|h| plugins::views(&h)).unwrap_or_default();
        let plugin_items: Vec<_> = manifests
            .into_iter()
            .enumerate()
            .map(|(i, m)| {
                let on = self.page == Page::Plugin(m.id.clone());
                let dot = self.updates.available(&m.id).is_some();
                let id = m.id.clone();
                nav_item(("settings-plugin-page", i), primary_icon(&m), m.name.clone(), on, dot)
                    .on_click(cx.listener(move |this, _, _, cx| this.go_to(Page::Plugin(id.clone()), cx)))
            })
            .collect();
        div()
            .id("settings-sidebar")
            .w(px(SIDEBAR_W))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .px(px(10.))
            .py(px(12.))
            .bg(theme::c(SIDEBAR_BG))
            .border_r_1()
            .border_color(theme::c(DIVIDER))
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(sidebar_heading("オプション"))
            .children(core)
            .when(!plugin_items.is_empty(), |d| d.child(sidebar_heading("プラグイン設定").mt(px(14.))).children(plugin_items))
    }

    fn render_appearance(&self, cx: &mut Context<Self>) -> Div {
        let settings = prefs::get(cx);
        let ui_font = settings.ui_font.clone().filter(|f| !f.trim().is_empty());
        let caption_font = settings.caption_font.clone().filter(|f| !f.trim().is_empty());
        let default_caption = self.default_caption.as_deref();
        let effective_caption: Option<SharedString> =
            caption_font.as_deref().or(default_caption).or_else(|| prefs::effective_caption_font(settings)).map(|f| SharedString::from(f.to_owned()));
        let preview_note: SharedString = match (&caption_font, default_caption, &ui_font) {
            (Some(f), _, _) => format!("字幕フォント: {f}"),
            (None, Some(f), _) => format!("OS 標準の字幕フォント（{f}）を使用"),
            (None, None, Some(f)) => format!("UI フォント（{f}）を使用"),
            (None, None, None) => "システム標準のフォントを使用".to_owned(),
        }
        .into();
        let ui_label: SharedString = ui_font.clone().unwrap_or_else(|| "システム標準".into()).into();
        let caption_label: SharedString = caption_font.clone().unwrap_or_else(|| default_caption_button_label(default_caption)).into();
        div()
            .flex()
            .flex_col()
            .child(theme::setting_group_heading("フォント"))
            .child(theme::setting_item(
                "UI フォント",
                Some("設定・番組表・プレーヤーの文字に使うフォント"),
                font_button("font-ui", ui_label, ui_font.clone(), self.font_picker == Some(FontTarget::Ui))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_font_picker(FontTarget::Ui, window, cx))),
            ))
            .when(self.font_picker == Some(FontTarget::Ui), |d| d.child(self.render_font_picker(FontTarget::Ui, ui_font.as_deref(), cx)))
            .child(theme::setting_item(
                "字幕フォント",
                Some("ARIB 字幕の表示に使うフォント"),
                font_button("font-caption", caption_label, effective_caption.clone().map(String::from), self.font_picker == Some(FontTarget::Caption))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_font_picker(FontTarget::Caption, window, cx))),
            ))
            .when(self.font_picker == Some(FontTarget::Caption), |d| {
                d.child(self.render_font_picker(FontTarget::Caption, caption_font.as_deref(), cx))
            })
            .child(theme::setting_block("字幕プレビュー", Some(preview_note), caption_preview(effective_caption)))
    }

    fn render_font_picker(&self, target: FontTarget, current: Option<&str>, cx: &mut Context<Self>) -> Div {
        let fonts = self.fonts.as_deref().unwrap_or(&[]);
        let query = self.font_search.read(cx).query().to_owned();
        let matches = filter_fonts(fonts, &query);
        let total = matches.len();
        let rows: Vec<_> = matches
            .into_iter()
            .take(FONT_LIST_LIMIT)
            .enumerate()
            .map(|(i, name)| {
                let on = current == Some(name.as_ref());
                let pick = name.to_string();
                div()
                    .id(("font-row", i))
                    .flex_none()
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(R_SM))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .cursor_pointer()
                    .text_size(px(BODY))
                    .font_family(name.clone())
                    .when(on, |d| d.bg(theme::c(FILL_ACTIVE)).text_color(theme::c(TEXT)))
                    .when(!on, |d| d.text_color(theme::c(TEXT_2)).hover(|d| d.bg(theme::c(FILL_HOVER)).text_color(theme::c(TEXT))))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let pick = pick.clone();
                        prefs::edit(cx, |s| set_font(s, target, Some(pick)));
                    }))
                    .child(div().min_w_0().truncate().child(name.clone()))
                    .when(on, |d| d.child(theme::icon(Icon::Check, 13., ACCENT)))
            })
            .collect();
        let reset_label = match target {
            FontTarget::Ui => "システム標準に戻す",
            FontTarget::Caption => "OS標準に戻す",
        };
        let count: SharedString = match total {
            0 if fonts.is_empty() => "フォントの一覧を取得できませんでした".into(),
            0 => "一致するフォントはありません".into(),
            n if n > FONT_LIST_LIMIT => format!("{n} 件中 {FONT_LIST_LIMIT} 件を表示しています。名前で絞り込んでください").into(),
            n => format!("{n} 件").into(),
        };
        div()
            .mb(px(8.))
            .p(px(10.))
            .rounded(px(R_MD))
            .bg(theme::c(FILL))
            .border_1()
            .border_color(theme::c(DIVIDER))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(self.font_search.clone()))
                    .child(
                        theme::button(("font-reset", target as usize), reset_label, Some(Icon::Back), false)
                            .h(px(30.))
                            .when(current.is_none(), |d| d.opacity(0.5))
                            .on_click(cx.listener(move |_, _, _, cx| prefs::edit(cx, |s| set_font(s, target, None)))),
                    ),
            )
            .child(div().id(("font-list", target as usize)).max_h(px(260.)).overflow_y_scroll().flex().flex_col().gap(px(1.)).children(rows))
            .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(count))
    }

    fn render_connection(&self, cx: &mut Context<Self>) -> Div {
        let running = matches!(self.connection, Probe::Running);
        let settings = prefs::get(cx);
        let both = settings.effective_epgstation_url().is_some() && settings.effective_konomitv_url().is_some();
        div()
            .flex()
            .flex_col()
            .child(theme::setting_group_heading("Mirakurun"))
            .child(theme::setting_block(
                "サーバー URL",
                Some("接続を確認してから保存し、プレーヤーをこの Mirakurun に切り替えます。空にして適用すると設定を消去します"),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div().flex().flex_row().items_center().gap(px(8.)).child(div().flex_1().min_w_0().child(self.mirakurun_field.clone())).child(
                            theme::button("settings-connection-apply", "接続テスト＆適用", Some(Icon::Check), true)
                                .when(running, |d| d.opacity(0.5))
                                .on_click(cx.listener(|this, _, _, cx| this.apply_connection(cx))),
                        ),
                    )
                    .children(prefs_ui::probe_note(&self.connection)),
            ))
            .child(theme::setting_group_heading("録画サーバー"))
            .child(self.render_server(RecorderKind::EpgStation, "番組表からの録画予約と録画一覧の取得に使用します", cx))
            .child(self.render_server(RecorderKind::KonomiTv, "録画一覧の再生と CM チャプター情報の取得に使用します", cx))
            .when(both, |d| {
                d.child(
                    div()
                        .mt(px(4.))
                        .p(px(10.))
                        .rounded(px(R_MD))
                        .bg(theme::c(ACCENT_SOFT))
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(8.))
                        .text_size(px(SMALL))
                        .text_color(theme::c(TEXT))
                        .child(theme::icon(Icon::Network, 13., ACCENT))
                        .child(div().flex_1().min_w_0().child(BOTH_SERVERS_NOTE)),
                )
            })
    }

    /// One recording server: its URL, 接続テスト＆適用, and 解除 while it is set up.
    fn render_server(&self, kind: RecorderKind, description: &'static str, cx: &mut Context<Self>) -> Div {
        let settings = prefs::get(cx);
        let saved = match kind {
            RecorderKind::KonomiTv => settings.effective_konomitv_url(),
            _ => settings.effective_epgstation_url(),
        }
        .map(|url| SharedString::from(format!("保存済み: {url}")));
        let form = match kind {
            RecorderKind::KonomiTv => &self.konomitv,
            _ => &self.epgstation,
        };
        let running = matches!(form.probe, Probe::Running);
        let configured = saved.is_some();
        theme::setting_block(
            recorder_name(kind),
            Some(description),
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(form.field.clone()))
                        .child(
                            theme::button(("settings-recorder-apply", kind as usize), "接続テスト＆適用", Some(Icon::Check), true)
                                .when(running, |d| d.opacity(0.5))
                                .on_click(cx.listener(move |this, _, _, cx| this.apply_server(kind, cx))),
                        )
                        .when(configured, |d| {
                            d.child(
                                theme::button(("settings-recorder-clear", kind as usize), "解除", Some(Icon::Close), false)
                                    .on_click(cx.listener(move |this, _, _, cx| this.clear_server(kind, cx))),
                            )
                        }),
                )
                .children(prefs_ui::probe_note(&form.probe))
                .children(saved.map(|t| div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).truncate().child(t))),
        )
    }

    fn apply_buffer_dir(&self, cx: &mut App) {
        let raw = self.buffer_dir_field.read(cx).query().trim().to_owned();
        prefs::edit(cx, |s| s.buffer_dir = (!raw.is_empty()).then(|| PathBuf::from(raw)));
    }

    fn render_playback(&self, cx: &mut Context<Self>) -> Div {
        let settings = prefs::get(cx);
        let selected_mb = settings.clamped_timeshift_buffer_mb();
        let seek_step = settings.clamped_seek_step_secs();
        let hide_ms = settings.clamped_controls_hide_ms();
        let auto_skip_cm = settings.auto_skip_cm;
        let captions = settings.captions;
        let always_on_top = settings.always_on_top;
        let in_use_buf = format!("使用中: {}（次回選局から反映）", settings.resolved_buffer_dir().display());
        let buffer_control = theme::segmented(TIMESHIFT_PRESETS.iter().map(|&(mb, label)| {
            (
                div().id(("ts-buf", mb as usize)).on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.timeshift_buffer_mb = mb)).child(label),
                selected_mb == mb,
            )
        }));
        let seek_control = theme::segmented(SEEK_STEP_PRESETS.iter().map(|&(secs, label)| {
            (
                div().id(("seek-step", secs as usize)).on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.seek_step_secs = secs)).child(label),
                seek_step == secs,
            )
        }));
        let hide_control = theme::segmented(CONTROLS_HIDE_PRESETS.iter().map(|&(ms, label)| {
            (
                div().id(("ctrl-hide", ms as usize)).on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.controls_hide_ms = ms)).child(label),
                hide_ms == ms,
            )
        }));
        let retained = self.marin.upgrade().and_then(|marin| {
            let marin = marin.read(cx);
            let timeline = marin.current_timeline()?;
            let retained_secs = ((timeline.live - timeline.oldest).max(0) / timeshift::SECOND) as u64;
            let active_mb = marin.tuned.as_ref().map(|t| (t.buffer.capacity() / (1 << 20)) as u32).unwrap_or(selected_mb);
            Some(format!("現在の遡及可能時間: {} / 最大目安 約{}分", format_duration_ja(retained_secs), (active_mb / 128).max(1)))
        });
        div()
            .flex()
            .flex_col()
            .child(theme::setting_group_heading("タイムシフト"))
            .child(theme::setting_block(
                "バッファ容量",
                Some("次回選局から反映されます"),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().flex().flex_row().child(buffer_control))
                    .children(retained.map(|text| div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(text))),
            ))
            .child(theme::setting_block(
                "バッファ保存先",
                Some(in_use_buf),
                prefs_ui::folder_row(&self.buffer_dir_field, "buffer-dir-browse", "タイムシフトバッファ保存先フォルダを選択", |s, path| s.buffer_dir = Some(path))
                    .child(theme::button("buffer-dir-apply", "適用", Some(Icon::Check), true).on_click(cx.listener(|this, _, _, cx| this.apply_buffer_dir(cx)))),
            ))
            .child(theme::setting_item("シーク移動幅", Some("戻る・進むで移動する秒数"), seek_control))
            .child(theme::setting_group_heading("再生"))
            .child(theme::setting_item(
                "自動 CM スキップ",
                Some("チャプター情報がある録画・TS 再生時に CM 区間を自動でスキップする"),
                theme::switch("settings-auto-skip-cm", auto_skip_cm).on_click(|_, _, cx: &mut App| prefs::edit(cx, |s| s.auto_skip_cm = !s.auto_skip_cm)),
            ))
            .child(theme::setting_item(
                "字幕を表示",
                Some("放送に字幕があるときに表示する"),
                theme::switch("settings-captions-toggle", captions).on_click(|_, _, cx: &mut App| prefs::edit(cx, |s| s.captions = !s.captions)),
            ))
            .child(theme::setting_group_heading("ウィンドウ"))
            .child(theme::setting_item("操作バーを隠すまでの時間", Some("マウスが止まってから操作バーを隠すまで"), hide_control))
            .child(theme::setting_item(
                "常に最前面に表示",
                None::<&str>,
                theme::switch("settings-always-on-top-toggle", always_on_top).on_click(|_, _, cx: &mut App| prefs::edit(cx, |s| s.always_on_top = !s.always_on_top)),
            ))
    }

    fn apply_record_dir(&self, cx: &mut App) {
        let raw = self.record_dir_field.read(cx).query().trim().to_owned();
        prefs::edit(cx, |s| s.record_dir = (!raw.is_empty()).then(|| PathBuf::from(raw)));
    }

    fn render_capture_page(&self, cx: &mut Context<Self>) -> Div {
        let settings = prefs::get(cx);
        let record_by_series = settings.record_by_series;
        let stop_at_end = settings.record_stop_at_program_end;
        let record_in_use = format!("使用中: {}", prefs::record_dir(cx).display());
        div()
            .flex()
            .flex_col()
            .child(theme::setting_group_heading("録画"))
            .child(theme::setting_block(
                "録画保存先",
                Some(record_in_use),
                prefs_ui::folder_row(&self.record_dir_field, "record-dir-browse", "録画保存先フォルダを選択", |s, path| s.record_dir = Some(path))
                    .child(theme::button("record-dir-apply", "適用", Some(Icon::Check), true).on_click(cx.listener(|this, _, _, cx| this.apply_record_dir(cx)))),
            ))
            .child(theme::setting_item(
                "シリーズごとにフォルダ分けして録画",
                Some("録画フォルダ配下にシリーズ名のサブフォルダを作成して保存する"),
                theme::switch("record-by-series", record_by_series).on_click(|_, _, cx: &mut App| prefs::edit(cx, |s| s.record_by_series = !s.record_by_series)),
            ))
            .child(theme::setting_item(
                "番組終了で録画を停止",
                Some("録画開始時に放送中だった番組が終わると停止する"),
                theme::switch("record-stop-at-program-end", stop_at_end)
                    .on_click(|_, _, cx: &mut App| prefs::edit(cx, |s| s.record_stop_at_program_end = !s.record_stop_at_program_end)),
            ))
            .child(theme::setting_group_heading("キャプチャ"))
            .children(prefs_ui::capture_items(cx).into_iter().map(|item| theme::setting_item(item.title, item.description, item.control)))
            .child(theme::setting_block("キャプチャ保存先", None::<&str>, prefs_ui::capture_dir_block(&self.capture, cx)))
    }

    fn current_program_info(&self, cx: &App) -> ProgramInfo {
        self.marin.upgrade().map(|m| m.read(cx).current_program_info()).unwrap_or_default()
    }

    fn preview_meta(&self, cx: &App) -> Meta {
        if let Some(marin) = self.marin.upgrade() {
            let meta = marin.read(cx).capture_meta();
            if meta.program.is_some() || meta.service.is_some() {
                let enriched = self.enrich.enrichment();
                return Meta {
                    work: enriched.and_then(|e| e.work.clone()).or(meta.work).or_else(|| meta.program.clone()),
                    episode: enriched.and_then(|e| e.episode.clone()).or(meta.episode).or_else(|| Some("1".into())),
                    tags: enriched.map(|e| e.tags.clone()).unwrap_or(meta.tags),
                    broadcast_time: meta.broadcast_time.or_else(|| Some(Timestamp::now())),
                    ..meta
                };
            }
        }
        Meta {
            work: Some("灯台守のマリン".into()),
            episode: Some("7".into()),
            program: Some("灯台守のマリン #7「霧の夜に」".into()),
            service: Some("マリンテレビ".into()),
            broadcast_time: Some(Timestamp::now()),
            ..Meta::default()
        }
    }

    fn render_filename(&self, cx: &mut Context<Self>) -> Div {
        let raw = self.template_field.read(cx).query().to_owned();
        let parsed = NameTemplate::parse(&raw);
        let format: Format = prefs::get(cx).format.into();
        let preview_meta = self.preview_meta(cx);
        let now = Timestamp::now();
        let is_default = raw == DEFAULT_TEMPLATE;

        let chips = TEMPLATE_CHIPS.iter().enumerate().map(|(i, &(token, desc))| {
            let field = self.template_field.clone();
            theme::chip(("tpl-chip", i), format!("{token} ({desc})"), false).on_click(move |_, _, cx: &mut App| {
                field.update(cx, |f, cx| f.append(token, cx));
            })
        });

        let preview_box = match &parsed {
            Ok(tpl) => {
                let rel = tpl.render(&preview_meta, Pts90k::new(900_090), now, format).display().to_string();
                div()
                    .p(px(12.))
                    .rounded(px(R_SM))
                    .bg(theme::c(FILL))
                    .border_1()
                    .border_color(theme::c(DIVIDER))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child("保存パスのプレビュー"))
                    .child(div().text_size(px(BODY)).text_color(theme::c(TEXT)).child(SharedString::from(rel)))
            }
            Err(err) => div()
                .p(px(12.))
                .rounded(px(R_SM))
                .bg(theme::c(0xFFB34014))
                .border_1()
                .border_color(theme::c(WARN))
                .flex()
                .flex_row()
                .items_start()
                .gap(px(8.))
                .text_size(px(SMALL))
                .text_color(theme::c(WARN))
                .child(theme::icon(Icon::Alert, 14., WARN))
                .child(div().flex_1().min_w_0().child(SharedString::from(format!("{err}（有効なテンプレートになるまで保存されません）")))),
        };

        let reset_field = self.template_field.clone();
        let template_control = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().flex().flex_row().items_center().gap(px(8.)).child(div().flex_1().min_w_0().child(self.template_field.clone())).when(!is_default, |d| {
                d.child(theme::button("tpl-reset", "デフォルトに戻す", Some(Icon::Back), false).h(px(30.)).on_click(move |_, _, cx: &mut App| {
                    reset_field.update(cx, |f, cx| f.set_text(DEFAULT_TEMPLATE, cx));
                    prefs::edit(cx, |s| s.file_name_template = DEFAULT_TEMPLATE.to_owned());
                }))
            }))
            .child(preview_box);

        let enricher_installed = !plugin_ui::manifests_for_world(World::Enricher, cx).is_empty();
        let enrich_card = self.enrich.render_card_if_installed(
            enricher_installed,
            "set-enrich-refresh",
            &self.current_program_info(cx),
            cx.listener(|this, _, _, cx| {
                this.enrich.invalidate();
                cx.notify();
            }),
        );
        let enrich_cards = plugin_ui::render_world_cards_if_any(
            "set-enrich",
            World::Enricher,
            |this: &Self| &this.plugin_forms,
            |this: &mut Self| &mut this.plugin_forms,
            self,
            cx,
        );

        div()
            .flex()
            .flex_col()
            .child(theme::setting_group_heading("キャプチャのファイル名"))
            .child(theme::setting_block(
                "テンプレート",
                Some("拡張子 (.png / .jpg) は保存形式に応じて自動で付きます。/ でサブフォルダを分けられます"),
                template_control,
            ))
            .child(theme::setting_block(
                "変数",
                Some("クリックするとテンプレートの末尾に追加します"),
                div().flex().flex_row().flex_wrap().gap(px(6.)).children(chips),
            ))
            .when(enricher_installed, |d| {
                d.child(theme::setting_group_heading("番組情報プラグイン"))
                    .child(div().pt(px(4.)).flex().flex_col().gap(px(8.)).children(enrich_card).children(enrich_cards))
            })
    }

    fn render_keyboard(&self, cx: &mut Context<Self>) -> Div {
        let os = keymap::os(cx);
        let settings = prefs::get(cx).clone();
        let host = plugins::host(cx);
        let all_conflicts = keymap::conflicts(&settings, host.as_deref(), os);
        let has_any_override = !settings.keys.is_empty() || !settings.plugin_keys.is_empty();

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(SMALL))
                    .text_color(theme::c(TEXT_2))
                    .child("変更はプレーヤー・番組表・キャプチャにすぐ反映されます。+ を押してから割り当てたいキーを押してください。"),
            )
            .when(has_any_override, |d| {
                d.child(
                    theme::button("keys-reset-all", "すべてデフォルトに戻す", Some(Icon::Back), false)
                        .h(px(28.))
                        .px(px(10.))
                        .on_click(|_, _, cx: &mut App| {
                            prefs::edit(cx, |s| {
                                s.keys.clear();
                                s.plugin_keys.clear();
                            })
                        }),
                )
            });

        let groups: Vec<_> = keymap::GROUPS
            .iter()
            .map(|&group_name| {
                let rows: Vec<_> = keymap::COMMANDS
                    .iter()
                    .filter(|s| s.group == group_name)
                    .map(|spec| {
                        let cmd = spec.command;
                        let target = BindingTarget::Command(cmd);
                        let keys = keymap::effective_keys(&settings, cmd);
                        let overridden = keymap::is_overridden(&settings, cmd);
                        let row_conflicts = all_conflicts.get(&target);
                        self.render_key_row(
                            cmd as usize,
                            spec.label.to_owned(),
                            None,
                            None,
                            target,
                            keys,
                            overridden,
                            row_conflicts,
                            os,
                            cx,
                        )
                    })
                    .collect();

                div().flex().flex_col().child(theme::setting_group_heading(group_name)).children(rows)
            })
            .collect();

        let plugin_cmds = keymap::plugin_commands(host.as_deref());
        let plugin_section = (!plugin_cmds.is_empty()).then(|| {
            let rows: Vec<_> = plugin_cmds
                .into_iter()
                .enumerate()
                .map(|(i, pc)| {
                    let target = BindingTarget::Plugin(pc.step.clone());
                    let keys = keymap::effective_plugin_keys(&settings, &pc.step, &pc.defaults);
                    let overridden = settings.plugin_keys.contains_key(&pc.step);
                    let row_conflicts = all_conflicts.get(&target);
                    self.render_key_row(
                        10_000 + i,
                        pc.label,
                        Some(pc.plugin_name),
                        Some(pc.context_label),
                        target,
                        keys,
                        overridden,
                        row_conflicts,
                        os,
                        cx,
                    )
                })
                .collect();
            div().flex().flex_col().child(theme::setting_group_heading("プラグイン")).children(rows)
        });

        div()
            .flex()
            .flex_col()
            .child(header.pt(px(12.)))
            .children(groups)
            .children(plugin_section)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_key_row(
        &self,
        row_id: usize,
        label: String,
        subtitle: Option<String>,
        context_badge: Option<&'static str>,
        target: BindingTarget,
        keys: Vec<String>,
        overridden: bool,
        row_conflicts: Option<&Vec<(String, Vec<String>)>>,
        os: keymap::Os,
        cx: &mut Context<Self>,
    ) -> Div {
        let recording_this = self.recording.as_ref() == Some(&target);

        let chips: Vec<_> = keys.iter().enumerate().map(|(idx, raw)| {
            let display = keymap::format_key(raw, os);
            let conflicted = row_conflicts.is_some_and(|list| list.iter().any(|(k, _)| k == raw));
            let raw_to_remove = raw.clone();
            let del_target = target.clone();
            div()
                .id(("key-chip", row_id * 32 + idx))
                .flex_none()
                .h(px(26.))
                .pl(px(9.))
                .pr(px(5.))
                .rounded(px(R_SM))
                .border_1()
                .bg(theme::c(if conflicted { 0xFFB34024 } else { FILL }))
                .border_color(theme::c(if conflicted { WARN } else { BORDER }))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .text_size(px(SMALL))
                .text_color(theme::c(if conflicted { WARN } else { TEXT }))
                .child(SharedString::from(display))
                .child(
                    div()
                        .id(("key-del", row_id * 32 + idx))
                        .size(px(16.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::c(FILL_HOVER)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx: &mut App| {
                            let remove = raw_to_remove.clone();
                            let t = del_target.clone();
                            let defaults = match &t {
                                BindingTarget::Plugin(step) => keymap::plugin_defaults(plugins::host(cx).as_deref(), step),
                                BindingTarget::Command(_) => Vec::new(),
                            };
                            prefs::edit(cx, |s| match t {
                                BindingTarget::Command(cmd) => {
                                    let mut cur = keymap::effective_keys(s, cmd);
                                    cur.retain(|k| k != &remove);
                                    keymap::set_keys(s, cmd, cur);
                                }
                                BindingTarget::Plugin(step) => {
                                    let mut cur = keymap::effective_plugin_keys(s, &step, &defaults);
                                    cur.retain(|k| k != &remove);
                                    keymap::set_plugin_keys(s, step, cur, &defaults);
                                }
                            });
                        })
                        .child(theme::icon(Icon::Close, 10., TEXT_2)),
                )
        })
        .collect();

        let rec_target = target.clone();
        let add_control = if recording_this {
            div()
                .id(("key-rec", row_id))
                .flex_none()
                .h(px(26.))
                .px(px(10.))
                .rounded(px(R_SM))
                .bg(theme::c(theme::ACCENT_SOFT))
                .border_1()
                .border_color(theme::c(ACCENT))
                .flex()
                .items_center()
                .text_size(px(SMALL))
                .text_color(theme::c(TEXT))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.recording = None;
                    cx.notify();
                }))
                .child("キーを押してください…")
        } else {
            div()
                .id(("key-add", row_id))
                .flex_none()
                .h(px(26.))
                .px(px(9.))
                .rounded(px(R_SM))
                .bg(theme::c(FILL))
                .border_1()
                .border_color(theme::c(BORDER))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(BODY))
                .text_color(theme::c(TEXT_2))
                .cursor_pointer()
                .hover(|d| d.bg(theme::c(FILL_HOVER)).text_color(theme::c(TEXT)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.recording = Some(rec_target.clone());
                    window.focus(&this.focus, cx);
                    cx.notify();
                }))
                .child("+")
        };

        let conflict_note = row_conflicts.map(|list| {
            let msg = list
                .iter()
                .map(|(k, others)| format!("{} が「{}」と競合しています", keymap::format_key(k, os), others.join("・")))
                .collect::<Vec<_>>()
                .join(" / ");
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .text_size(px(CAPTION))
                .text_color(theme::c(WARN))
                .child(theme::icon(Icon::Alert, 12., WARN))
                .child(SharedString::from(msg))
        });

        let reset_target = target;
        let label_col = div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(div().text_size(px(BODY)).text_color(theme::c(TEXT)).truncate().child(SharedString::from(label)))
                    .when_some(context_badge, |d, ctx_label| {
                        d.child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded_full()
                                .bg(theme::c(FILL))
                                .text_size(px(CAPTION))
                                .text_color(theme::c(TEXT_3))
                                .child(ctx_label),
                        )
                    }),
            )
            .when_some(subtitle, |d, sub| {
                d.child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).truncate().child(SharedString::from(sub)))
            });

        div()
            .py(px(10.))
            .border_b_1()
            .border_color(theme::c(if row_conflicts.is_some() { WARN } else { DIVIDER }))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(label_col)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .justify_end()
                            .gap(px(6.))
                            .children(chips)
                            .when(keys.is_empty() && !recording_this, |d| {
                                d.child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child("未割り当て"))
                            })
                            .child(add_control)
                            .when(overridden, |d| {
                                d.child(
                                    theme::icon_button(("key-reset", row_id), Icon::Back, 24.)
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(move |_, _, cx: &mut App| {
                                            let t = reset_target.clone();
                                            prefs::edit(cx, |s| match t {
                                                BindingTarget::Command(cmd) => {
                                                    s.keys.remove(&cmd);
                                                }
                                                BindingTarget::Plugin(step) => {
                                                    s.plugin_keys.remove(&step);
                                                }
                                            });
                                        }),
                                )
                            }),
                    ),
            )
            .children(conflict_note)
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.fonts.is_none() && self.page == Page::Core(Category::Appearance) {
            let names = window.text_system().all_font_names();
            self.default_caption = default_caption_font(&names);
            self.fonts = Some(installed_font_names(names));
        }
        if self.page == Page::Core(Category::FileName) {
            let program = self.current_program_info(cx);
            self.enrich.poll(plugins::host(cx).as_ref(), &prefs::get(cx).pipeline.enrichers, &program, plugins::settings_generation());
            if self.enrich.is_loading() {
                window.request_animation_frame();
            }
        }
        let (title, page): (SharedString, Div) = match self.page.clone() {
            Page::Core(category) => (
                category.label().into(),
                match category {
                    Category::Appearance => self.render_appearance(cx),
                    Category::Connection => self.render_connection(cx),
                    Category::Playback => self.render_playback(cx),
                    Category::Capture => self.render_capture_page(cx),
                    Category::FileName => self.render_filename(cx),
                    Category::Keyboard => self.render_keyboard(cx),
                    Category::Plugins => self.render_plugins_section(cx),
                },
            ),
            Page::Plugin(id) => match plugins::host(cx).and_then(|h| plugins::view(&h, &id)) {
                Some(manifest) => (manifest.name.clone().into(), self.render_plugin_page(manifest, cx)),
                None => (
                    "プラグイン".into(),
                    div().pt(px(16.)).text_size(px(BODY)).text_color(theme::c(TEXT_2)).child("このプラグインはインストールされていません。"),
                ),
            },
        };
        let title_bar_content = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(theme::icon(Icon::Settings, 15., TEXT_2))
            .child(div().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).child("設定"));
        let root = div().size_full().flex().flex_col().bg(theme::c(CONTENT_BG)).text_color(theme::c(TEXT));
        theme::apply_ui_font(root, prefs::get(cx))
            .id("settings-root")
            .track_focus(&self.focus)
            .key_context("SettingsWindow")
            .capture_key_down(cx.listener(Self::on_capture_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.recording.is_some() {
                        this.recording = None;
                        cx.notify();
                    }
                }),
            )
            .on_action(cx.listener(|_, _: &CloseSettings, window, _| window.remove_window()))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(theme::c(0x182230FF)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.install_dropped(paths.paths(), cx)))
            .child(
                theme::title_bar("settings-title-bar", window, None, title_bar_content, None)
                    .h(px(TITLE_BAR_H))
                    .bg(theme::c(SIDEBAR_BG))
                    .border_b_1()
                    .border_color(theme::c(DIVIDER)),
            )
            .child(
                div().flex_1().min_h_0().flex().flex_row().child(self.render_sidebar(cx)).child(
                    div().id("settings-page").flex_1().min_w_0().h_full().overflow_y_scroll().bg(theme::c(CONTENT_BG)).child(
                        div()
                            .max_w(px(CONTENT_MAX_W))
                            .px(px(32.))
                            .pt(px(24.))
                            .pb(px(40.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .pb(px(12.))
                                    .border_b_1()
                                    .border_color(theme::c(DIVIDER))
                                    .text_size(px(TITLE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(page),
                    ),
                ),
            )
    }
}

impl SettingsWindow {
    fn render_plugins_section(&mut self, cx: &mut Context<Self>) -> Div {
        let dir_text = cx.global::<Plugins>().dir().display().to_string();
        let checking = self.updates.checking();
        let header = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .py(px(12.))
            .border_b_1()
            .border_color(theme::c(DIVIDER))
            .child(
                div()
                    .flex_1()
                    .min_w(px(160.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().text_size(px(BODY)).font_weight(FontWeight::MEDIUM).child("プラグインフォルダ"))
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).truncate().child(dir_text)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(theme::button("plugins-open-folder", "フォルダを開く", Some(Icon::FolderOpen), false).on_click(cx.listener(|this, _, _, cx| this.open_plugins_folder(cx))))
                    .child(theme::button("plugins-reload", "再読み込み", Some(Icon::Back), false).on_click(|_, _, cx: &mut App| plugins::reload(cx)))
                    .child(
                        theme::button("plugins-check-updates", if checking { "確認中..." } else { "更新を確認" }, Some(Icon::Download), false)
                            .when(checking, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| this.check_plugin_updates(cx))),
                    ),
            );

        let available = self.updates.available_count();
        let banner = (available > 0).then(|| {
            div()
                .mt(px(12.))
                .p(px(12.))
                .rounded(px(R_MD))
                .bg(theme::c(ACCENT_SOFT))
                .border_1()
                .border_color(theme::c(0x3DB2FF80))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(BODY))
                        .text_color(theme::c(TEXT))
                        .child(theme::icon(Icon::Download, 15., ACCENT))
                        .child(plugin_ui::updates_banner_label(available)),
                )
                .child(theme::button("plugins-update-all", "すべて更新", Some(Icon::Download), true).on_click(cx.listener(|this, _, _, cx| this.install_all_updates(cx))))
        });
        let note = self.updates.note().filter(|_| !checking).map(|(text, is_err)| status_line(text.clone(), *is_err));

        let mut body = div().flex().flex_col().child(header).children(note).children(banner).child(div().mt(px(12.)).child(self.render_install_card(cx)));

        let loaded = match &cx.global::<Plugins>().0 {
            CorePlugins::Loading { .. } => None,
            CorePlugins::Failed { error, .. } => Some(Err(error.clone())),
            CorePlugins::Ready { host, errors, .. } => Some(Ok((host.clone(), errors.clone()))),
        };
        match loaded {
            None => {
                body = body.child(div().pt(px(16.)).text_size(px(BODY)).text_color(theme::c(TEXT_2)).child("プラグインを読み込んでいます..."));
            }
            Some(Err(error)) => {
                body = body.child(div().pt(px(16.)).child(status_line(error, true)));
            }
            Some(Ok((host, errors))) => {
                let manifests = plugins::views(&host);
                body = body.child(theme::setting_group_heading(format!("インストール済み（{}）", manifests.len())));
                for err in errors {
                    body = body.child(div().py(px(6.)).child(status_line(err, true)));
                }
                if manifests.is_empty() {
                    body = body.child(div().py(px(12.)).text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child("インストール済みのプラグインはありません。"));
                }
                for (mi, manifest) in manifests.into_iter().enumerate() {
                    let source = self.updates.source(&manifest.id).map(plugin_ui::install_source_label);
                    body = body.child(self.render_plugin_row(mi, manifest, source, cx));
                }

                let pipeline = prefs::get(cx).pipeline.clone();
                for world in [World::Enricher, World::Processor, World::Sink, World::Overlay, World::Panel, World::Chapter] {
                    let list = plugins::steps(&pipeline, world);
                    if list.len() > 1 {
                        body = body.child(self.render_stage_order(world, list, cx));
                    }
                }
            }
        }
        body
    }

    /// One installed plugin in the プラグイン list: what it is, where it came from, an update if
    /// there is one, its on/off switch and the switches of what it registered. Settings and
    /// uninstall live on its own page.
    fn render_plugin_row(&self, mi: usize, manifest: plugins::PluginView, source: Option<String>, cx: &mut Context<Self>) -> Div {
        let update = self.updates.available(&manifest.id).map(|(latest, url)| (plugin_ui::update_badge_label(&manifest.version.to_string(), latest), url.to_owned()));
        let page_id = manifest.id.clone();
        let ext_rows = self.extension_switches("plugin-ext", mi, &manifest, cx);
        let status = plugin_status(&manifest);
        let enable_id = manifest.id.clone();
        let enabled = manifest.enabled;
        div()
            .py(px(12.))
            .border_b_1()
            .border_color(theme::c(DIVIDER))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(theme::icon(primary_icon(&manifest), 15., ACCENT))
                            .child(div().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).truncate().child(SharedString::from(manifest.name.clone())))
                            .child(div().flex_none().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(format!("v{}", manifest.version)))
                            .children(manifest.worlds().into_iter().map(|w| pill(plugins::world_label(w), TEXT_2, FILL)))
                            .children(update.as_ref().map(|(label, _)| pill(label.clone(), ACCENT, ACCENT_SOFT)))
                            .children(status.map(|t| pill(t, TEXT_2, FILL))),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .children(update.map(|(_, url)| {
                                theme::button(("plugin-update", mi), "更新", Some(Icon::Download), true)
                                    .h(px(28.))
                                    .on_click(cx.listener(move |this, _, _, cx| this.install_update(url.clone(), cx)))
                            }))
                            .child(theme::switch(("plugin-enable", mi), enabled).on_click(cx.listener(move |_, _, _, cx| {
                                plugins::set_plugin_enabled(cx, &enable_id, !enabled);
                            })))
                            .child(
                                theme::button(("plugin-open-page", mi), "設定", Some(Icon::ChevronRight), false)
                                    .h(px(28.))
                                    .on_click(cx.listener(move |this, _, _, cx| this.go_to(Page::Plugin(page_id.clone()), cx))),
                            ),
                    ),
            )
            .children(source.map(|s| div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).truncate().child(SharedString::from(s))))
            .children(ext_rows)
    }

    /// A switch per extension the running plugin registered, turning it on or off in its own
    /// world's stage. A command has no stage: it gets a button that runs it in the player
    /// instead.
    fn extension_switches(&self, scope: &'static str, mi: usize, manifest: &plugins::PluginView, cx: &mut Context<Self>) -> Vec<Div> {
        let pipeline = prefs::get(cx).pipeline.clone();
        manifest
            .extensions
            .iter()
            .enumerate()
            .map(|(ei, ext)| {
                let step = StepRef { plugin: manifest.id.clone(), extension: ext.id.clone() };
                let description = match &ext.description {
                    Some(d) => format!("{} · {}  {step}", plugins::world_label(ext.world), d),
                    None => format!("{}  {step}", plugins::world_label(ext.world)),
                };
                let control = if ext.world == World::Command {
                    let marin = self.marin.clone();
                    theme::button((scope, mi * 32 + ei), "実行", Some(Icon::Play), false)
                        .h(px(28.))
                        .on_click(move |_, _, cx: &mut App| {
                            let _ = marin.update(cx, |marin, cx| marin.run_plugin_command(&step, cx));
                        })
                        .into_any_element()
                } else {
                    let enabled = plugins::steps(&pipeline, ext.world).contains(&step);
                    let m_clone = manifest.clone();
                    theme::switch((scope, mi * 32 + ei), enabled)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            plugins::toggle_saved(cx, &m_clone, &step);
                        }))
                        .into_any_element()
                };
                theme::setting_item(ext.label.clone(), Some(description), control).py(px(8.)).border_b_0()
            })
            .collect()
    }

    /// The plugin's recent log lines, newest last, with refresh and clear.
    fn render_plugin_logs(&self, id: &marin_plugin_host::PluginId, cx: &mut Context<Self>) -> Div {
        let host = plugins::host(cx);
        let logs = host.as_ref().map(|h| h.logs(id)).unwrap_or_default();
        let shown = logs.len().min(LOG_LINES);
        let lines = logs[logs.len() - shown..].iter().map(|entry| {
            let (label, color) = log_level_style(entry.level);
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(8.))
                .py(px(2.))
                .font_family("monospace")
                .text_size(px(CAPTION))
                .child(div().flex_none().text_color(theme::c(TEXT_3)).child(log_time(entry.timestamp_ms)))
                .child(div().flex_none().w(px(40.)).text_color(theme::c(color)).child(label))
                .child(div().min_w_0().flex_1().text_color(theme::c(TEXT)).child(SharedString::from(entry.message.clone())))
        });
        let clear_id = id.clone();
        div()
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(if logs.is_empty() { "ログはありません".to_owned() } else { format!("{} 行", logs.len()) }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(6.))
                            .child(theme::button("plugin-logs-refresh", "更新", Some(Icon::Back), false).h(px(28.)).on_click(cx.listener(|_, _, _, cx| cx.notify())))
                            .child(theme::button("plugin-logs-clear", "クリア", Some(Icon::Close), false).h(px(28.)).on_click(cx.listener(move |_, _, _, cx| {
                                if let Some(host) = plugins::host(cx) {
                                    host.clear_logs(&clear_id);
                                }
                                cx.notify();
                            }))),
                    ),
            )
            .when(!logs.is_empty(), |d| {
                d.child(
                    div()
                        .id("plugin-logs")
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .p(px(8.))
                        .rounded(px(R_SM))
                        .bg(theme::c(0x0000004D))
                        .border_1()
                        .border_color(theme::c(BORDER))
                        .children(lines),
                )
            })
    }

    /// The page of one installed plugin: what it is and where it came from, its update, its
    /// permissions, extension switches, settings form and uninstall.
    fn render_plugin_page(&mut self, manifest: plugins::PluginView, cx: &mut Context<Self>) -> Div {
        let source = self.updates.source(&manifest.id).cloned();
        let schema_fields = manifest.settings_schema.as_ref().map(plugin_ui::parse_schema_fields).unwrap_or_default();
        if !schema_fields.is_empty() && !self.plugin_forms.contains(&manifest.id) {
            self.plugin_forms.open(manifest.id.clone(), schema_fields, cx);
        }
        let version = manifest.version.to_string();
        let from_github = source.as_ref().is_some_and(|s| s.kind != marin_plugin_host::install::InstallSourceKind::Direct);
        let status = self.updates.status(&manifest.id);
        let status_text = update_status_text(status, &version, from_github);
        let update_url = self.updates.available(&manifest.id).map(|(_, url)| url.to_owned());
        let checking = self.updates.checking();
        let update_control = match update_url {
            Some(url) => theme::button("plugin-page-update", "更新", Some(Icon::Download), true)
                .on_click(cx.listener(move |this, _, _, cx| this.install_update(url.clone(), cx)))
                .into_any_element(),
            None if from_github => theme::button("plugin-page-check", if checking { "確認中..." } else { "更新を確認" }, Some(Icon::Download), false)
                .when(checking, |d| d.opacity(0.5))
                .on_click(cx.listener(|this, _, _, cx| this.check_plugin_updates(cx)))
                .into_any_element(),
            None => div().into_any_element(),
        };
        let perms = permission_badges(&manifest.permissions);
        let logs = self.render_plugin_logs(&manifest.id, cx);
        let worlds = manifest.worlds().into_iter().map(plugins::world_label).collect::<Vec<_>>().join(" / ");
        let enable_id = manifest.id.clone();
        let enabled = manifest.enabled;
        let enable_control = theme::switch("plugin-page-enable", enabled).on_click(cx.listener(move |_, _, _, cx| {
            plugins::set_plugin_enabled(cx, &enable_id, !enabled);
        }));
        let enable_caption = plugin_status(&manifest).unwrap_or(if enabled { "起動中" } else { "停止中。有効にするとプラグインのコードが動き、機能が使えるようになります" });
        let web_link = |label: &'static str, url: Option<String>| {
            url.filter(|u| !u.trim().is_empty()).map(|url| {
                let open = url.clone();
                let ok = crate::plugin_bridge::is_web_url(&url);
                info_row(label, url).when(ok, |d| d.cursor_pointer().on_mouse_down(gpui::MouseButton::Left, move |_, _, cx: &mut App| cx.open_url(open.trim())))
            })
        };
        let ext_rows = self.extension_switches("plugin-page-ext", 0, &manifest, cx);
        let form = self
            .plugin_forms
            .get(&manifest.id)
            .map(|form| plugin_ui::render_settings_form("plugin-page", 0, &manifest.id, form, false, |this: &mut Self| &mut this.plugin_forms, cx));
        let confirming = self.confirm_uninstall.as_ref() == Some(&manifest.id);
        let uninstall_control = if confirming {
            let id = manifest.id.clone();
            let name = manifest.name.clone();
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(theme::button("plugin-uninstall-cancel", "キャンセル", None, false).h(px(28.)).on_click(cx.listener(|this, _, _, cx| {
                    this.confirm_uninstall = None;
                    cx.notify();
                })))
                .child(
                    theme::button("plugin-uninstall-confirm", "削除する", None, false)
                        .h(px(28.))
                        .bg(theme::c(0xFF453A33))
                        .border_color(theme::c(theme::LIVE))
                        .text_color(theme::c(theme::LIVE))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.confirm_uninstall = None;
                            this.uninstall_plugin(id.clone(), name.clone(), cx);
                        })),
                )
        } else {
            let id = manifest.id.clone();
            div().child(theme::button("plugin-uninstall-ask", "アンインストール", None, false).h(px(28.)).on_click(cx.listener(move |this, _, _, cx| {
                this.confirm_uninstall = Some(id.clone());
                cx.notify();
            })))
        };

        div()
            .flex()
            .flex_col()
            .child(theme::setting_group_heading("情報"))
            .children(manifest.description.clone().filter(|d| !d.trim().is_empty()).map(|d| div().py(px(8.)).text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(d)))
            .child(info_row("バージョン", format!("v{version}")))
            .child(info_row("ID", manifest.id.to_string()))
            .child(theme::setting_item("有効", Some(enable_caption), enable_control))
            .when(!worlds.is_empty(), |d| d.child(info_row("種類", worlds)))
            .children(manifest.author.clone().map(|a| info_row("作者", a)))
            .children(manifest.license.clone().map(|l| info_row("ライセンス", l)))
            .children(web_link("ホームページ", manifest.homepage.clone()))
            .children(web_link("リポジトリ", manifest.repository.clone()))
            .children(source.as_ref().map(|s| info_row("取得元", plugin_ui::install_source_label(s))))
            .children(source.as_ref().filter(|s| s.kind != marin_plugin_host::install::InstallSourceKind::Direct).map(|s| info_row("URL", s.url.clone())))
            .child(theme::setting_item("更新", Some(status_text), update_control))
            .child(theme::setting_item(
                "権限",
                (perms.is_empty()).then_some("このプラグインは権限を要求しません"),
                div().flex().flex_row().flex_wrap().justify_end().gap(px(6.)).children(perms),
            ))
            .when(!ext_rows.is_empty(), |d| d.child(theme::setting_group_heading("機能")).children(ext_rows))
            .when_some(form, |d, form| d.child(theme::setting_group_heading("設定")).child(div().py(px(8.)).child(form)))
            .child(theme::setting_group_heading("ログ"))
            .child(logs)
            .child(theme::setting_group_heading("削除"))
            .child(theme::setting_item("アンインストール", Some("プラグインと保存データを削除します"), uninstall_control))
    }

    fn render_stage_order(&self, world: World, list: &[StepRef], cx: &mut Context<Self>) -> Div {
        let rows = list.iter().enumerate().map(|(i, step)| {
            let s_up = step.clone();
            let s_dn = step.clone();
            let base_id = (World::ALL.iter().position(|w| *w == world).unwrap_or(0) + 1) * 1000 + i * 2;
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px(px(8.))
                .py(px(4.))
                .rounded(px(R_SM))
                .bg(theme::c(FILL))
                .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT)).child(format!("{}. {}", i + 1, step)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(2.))
                        .child(theme::icon_button(("step-up", base_id), Icon::ArrowUp, 24.).on_click(cx.listener(move |_, _, _, cx| {
                            prefs::edit(cx, |s| {
                                if let Some(list) = plugins::steps_mut(&mut s.pipeline, world) {
                                    plugins::shift(list, &s_up, -1);
                                }
                            });
                        })))
                        .child(theme::icon_button(("step-dn", base_id + 1), Icon::ArrowDown, 24.).on_click(cx.listener(move |_, _, _, cx| {
                            prefs::edit(cx, |s| {
                                if let Some(list) = plugins::steps_mut(&mut s.pipeline, world) {
                                    plugins::shift(list, &s_dn, 1);
                                }
                            });
                        }))),
                )
        });
        div()
            .mt(px(16.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(format!("{}の実行順", plugins::world_label(world))))
            .children(rows)
    }
}

fn permission_badges(p: &Permissions) -> Vec<Div> {
    plugins::permission_labels(p)
        .into_iter()
        .map(|(glyph, label)| {
            div()
                .px(px(7.))
                .py(px(2.))
                .rounded_full()
                .bg(theme::c(0xFFFFFF0A))
                .border_1()
                .border_color(theme::c(BORDER))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .text_size(px(CAPTION))
                .text_color(theme::c(TEXT_2))
                .child(theme::icon(glyph, 11., TEXT_2))
                .child(label)
        })
        .collect()
}

/// How many of a plugin's log lines its page shows.
const LOG_LINES: usize = 200;

fn log_level_style(level: LogLevel) -> (&'static str, u32) {
    match level {
        LogLevel::Debug => ("DEBUG", TEXT_3),
        LogLevel::Info => ("INFO", ACCENT),
        LogLevel::Warn => ("WARN", theme::WARN),
        LogLevel::Error => ("ERROR", theme::LIVE),
    }
}

/// `21:34:05` in JST.
fn log_time(timestamp_ms: u64) -> String {
    let t = i64::try_from(timestamp_ms).unwrap_or(i64::MAX);
    let secs = (t / 1000).rem_euclid(60);
    format!("{}:{secs:02}", jst::hhmm(t))
}

/// The icon of a plugin's first world, for lists that show one icon per plugin.
fn primary_icon(m: &plugins::PluginView) -> Icon {
    m.worlds().first().copied().map_or(Icon::Plugin, plugins::world_icon)
}

/// A short note when an enabled plugin is not running (still starting, failed to start, or
/// stopped after crashes; its log says which).
fn plugin_status(m: &plugins::PluginView) -> Option<&'static str> {
    (m.enabled && !m.running).then_some("起動していません（ログを確認）")
}

fn format_duration_ja(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}時間{m}分{s}秒")
    } else if m > 0 {
        format!("{m}分{s}秒")
    } else {
        format!("{s}秒")
    }
}

/// A sidebar entry. `dot` marks it with the accent, for a pending plugin update.
fn nav_item(id: impl Into<gpui::ElementId>, glyph: Icon, label: impl Into<SharedString>, on: bool, dot: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(30.))
        .px(px(10.))
        .rounded(px(R_SM))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(9.))
        .cursor_pointer()
        .text_size(px(BODY))
        .when(on, |d| d.bg(theme::c(FILL_ACTIVE)).text_color(theme::c(TEXT)).font_weight(FontWeight::MEDIUM))
        .when(!on, |d| d.text_color(theme::c(TEXT_2)).hover(|d| d.bg(theme::c(FILL_HOVER)).text_color(theme::c(TEXT))))
        .child(theme::icon(glyph, 15., if on { ACCENT } else { TEXT_2 }))
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
        .when(dot, |d| d.child(div().flex_none().size(px(7.)).rounded_full().bg(theme::c(ACCENT))))
}

fn sidebar_heading(text: &'static str) -> Div {
    div().px(px(10.)).pt(px(4.)).pb(px(6.)).text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(theme::c(TEXT_3)).child(text)
}

/// The button that shows the chosen font, in that font, and opens the picker under its row.
fn font_button(id: &'static str, label: SharedString, font: Option<String>, open: bool) -> Stateful<Div> {
    theme::button(id, label, None, false)
        .max_w(px(260.))
        .when_some(font, |d, f| d.font_family(f))
        .when(open, |d| d.bg(theme::c(FILL_ACTIVE)))
        .child(theme::icon(Icon::ChevronDown, 13., TEXT_2))
}

/// A dark 16:9 frame with one line of sample caption text in `font`, drawn with the same drop
/// shadow `captions::render_caption_with_font` gives captions without a background colour.
fn caption_preview(font: Option<SharedString>) -> Div {
    div()
        .relative()
        .w(px(384.))
        .h(px(216.))
        .rounded(px(R_MD))
        .overflow_hidden()
        .bg(theme::c(0x07080CFF))
        .border_1()
        .border_color(theme::c(BORDER))
        .child(
            div().absolute().left_0().right_0().bottom(px(24.)).flex().justify_center().child(
                div()
                    .relative()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when_some(font, |d, f| d.font_family(f))
                    .child(div().absolute().left(px(1.5)).top(px(1.5)).whitespace_nowrap().text_color(rgba(0x000000CC)).child(CAPTION_PREVIEW_TEXT))
                    .child(div().relative().whitespace_nowrap().text_color(theme::c(0xFFFFFFFF)).child(CAPTION_PREVIEW_TEXT)),
            ),
        )
}

fn set_font(s: &mut Settings, target: FontTarget, font: Option<String>) {
    match target {
        FontTarget::Ui => s.ui_font = font,
        FontTarget::Caption => s.caption_font = font,
    }
}

/// The OS font families worth listing: no blanks and no `.`-prefixed system-private families,
/// sorted ignoring case, each once.
fn installed_font_names(names: Vec<String>) -> Vec<SharedString> {
    let mut names: Vec<String> = names.into_iter().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty() && !n.starts_with('.')).collect();
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
    names.dedup();
    names.into_iter().map(SharedString::from).collect()
}

/// The fonts whose name contains every space-separated word of `query`, ignoring case.
fn filter_fonts<'a>(fonts: &'a [SharedString], query: &str) -> Vec<&'a SharedString> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    fonts
        .iter()
        .filter(|name| {
            let name = name.to_lowercase();
            words.iter().all(|w| name.contains(w.as_str()))
        })
        .collect()
}

const BOTH_SERVERS_NOTE: &str = "両方接続中: 録画予約は EPGStation、録画一覧とチャプター取得は KonomiTV を優先します（ライブラリで切替可能）。";

/// Saves (or with `None`, forgets) a server's URL. The single-server setting of older versions
/// is cleared when it named the same kind, so it cannot bring a removed server back.
fn set_server_url(s: &mut Settings, kind: RecorderKind, url: Option<String>) {
    match kind {
        RecorderKind::EpgStation => s.epgstation_url = url,
        RecorderKind::KonomiTv => s.konomitv_url = url,
        RecorderKind::None => return,
    }
    if s.recorder_kind == kind {
        s.recorder_kind = RecorderKind::None;
        s.recorder_url = None;
    }
}

/// The OS default caption font among `installed`, else the platform's own name for it.
fn default_caption_font(installed: &[String]) -> Option<String> {
    prefs::resolve_default_caption_font(installed).map(str::to_owned)
}

/// `標準 (Hiragino Maru Gothic ProN)`: the caption font button while no font is picked.
fn default_caption_button_label(resolved: Option<&str>) -> String {
    format!("標準 ({})", resolved.unwrap_or_else(|| prefs::default_caption_font_label()))
}

fn recorder_name(kind: RecorderKind) -> &'static str {
    match kind {
        RecorderKind::None => "なし",
        RecorderKind::EpgStation => "EPGStation",
        RecorderKind::KonomiTv => "KonomiTV",
    }
}

fn recorder_placeholder(kind: RecorderKind) -> &'static str {
    match kind {
        RecorderKind::None => "",
        RecorderKind::EpgStation => "http://192.168.1.10:8888",
        RecorderKind::KonomiTv => "http://192.168.1.10:7000",
    }
}

/// `KonomiTV v0.11.0（チャプター対応）に接続しました`.
fn recorder_connected_label(info: &RecorderInfo) -> String {
    let version = info.version.trim();
    let version = if version.starts_with(|c: char| c.is_ascii_digit()) { format!(" v{version}") } else if version.is_empty() || version == "unknown" { String::new() } else { format!(" {version}") };
    let mut features = Vec::new();
    if info.has_chapters {
        features.push("チャプター対応");
    }
    if info.can_reserve {
        features.push("予約対応");
    }
    let features = if features.is_empty() { " ".to_owned() } else { format!("（{}）", features.join("・")) };
    format!("{}{version}{features}に接続しました", recorder_name(info.kind))
}

/// The update line on a plugin's page.
fn update_status_text(status: Option<&Result<UpdateStatus, String>>, installed: &str, from_github: bool) -> String {
    match status {
        Some(Ok(UpdateStatus::Available { latest_version, .. })) => format!("更新があります: {}", plugin_ui::update_badge_label(installed, latest_version)),
        Some(Ok(UpdateStatus::UpToDate)) => "最新です".into(),
        Some(Err(e)) => format!("確認できませんでした: {e}"),
        Some(Ok(UpdateStatus::Unsupported)) | None if !from_github => "GitHub からインストールしたプラグインのみ確認できます".into(),
        Some(Ok(UpdateStatus::Unsupported)) | None => "未確認".into(),
    }
}

fn status_line(text: String, is_err: bool) -> Div {
    let color = if is_err { WARN } else { ACCENT };
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(6.))
        .pt(px(10.))
        .text_size(px(SMALL))
        .text_color(theme::c(color))
        .child(theme::icon(if is_err { Icon::Alert } else { Icon::Check }, 13., color))
        .child(div().flex_1().min_w_0().child(SharedString::from(text)))
}

fn pill(text: impl Into<SharedString>, color: u32, bg: u32) -> Div {
    div().flex_none().px(px(7.)).py(px(1.)).rounded_full().bg(theme::c(bg)).text_size(px(CAPTION)).text_color(theme::c(color)).child(text.into())
}

/// A label and a read-only value on one line, for a plugin's details.
fn info_row(label: &'static str, value: String) -> Div {
    div()
        .flex()
        .flex_row()
        .items_baseline()
        .justify_between()
        .gap(px(16.))
        .py(px(8.))
        .border_b_1()
        .border_color(theme::c(DIVIDER))
        .child(div().flex_none().text_size(px(BODY)).text_color(theme::c(TEXT_2)).child(label))
        .child(div().min_w_0().truncate().text_size(px(SMALL)).text_color(theme::c(TEXT)).child(SharedString::from(value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_duration_ja_formats_seconds_minutes_hours() {
        assert_eq!(format_duration_ja(45), "45秒");
        assert_eq!(format_duration_ja(83), "1分23秒");
        assert_eq!(format_duration_ja(3661), "1時間1分1秒");
    }

    #[test]
    fn installed_font_names_drop_private_and_blank_families_and_sort_once() {
        let names = installed_font_names(vec![
            "Hiragino Sans".into(),
            ".SF NS".into(),
            "  ".into(),
            "arial".into(),
            "Hiragino Sans".into(),
            "BIZ UDGothic".into(),
        ]);
        assert_eq!(names, vec![SharedString::from("arial"), "BIZ UDGothic".into(), "Hiragino Sans".into()]);
    }

    #[test]
    fn filter_fonts_matches_every_word_ignoring_case() {
        let fonts: Vec<SharedString> = vec!["Hiragino Sans".into(), "Hiragino Mincho ProN".into(), "Noto Sans JP".into()];
        let names = |q: &str| filter_fonts(&fonts, q).into_iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(names(""), vec!["Hiragino Sans", "Hiragino Mincho ProN", "Noto Sans JP"]);
        assert_eq!(names("sans"), vec!["Hiragino Sans", "Noto Sans JP"]);
        assert_eq!(names("HIRA  sans"), vec!["Hiragino Sans"]);
        assert!(names("游ゴシック").is_empty());
    }

    #[test]
    fn recorder_connected_label_names_the_server_version_and_features() {
        let info = |kind, version: &str, can_reserve, has_chapters| RecorderInfo { kind, version: version.into(), can_reserve, has_chapters };
        assert_eq!(recorder_connected_label(&info(RecorderKind::EpgStation, "2.10.0", true, false)), "EPGStation v2.10.0（予約対応）に接続しました");
        assert_eq!(recorder_connected_label(&info(RecorderKind::KonomiTv, "0.11.0", false, true)), "KonomiTV v0.11.0（チャプター対応）に接続しました");
        assert_eq!(recorder_connected_label(&info(RecorderKind::KonomiTv, "unknown", false, false)), "KonomiTV に接続しました");
    }

    #[test]
    fn update_status_text_covers_each_state() {
        let available = Ok(UpdateStatus::Available { latest_version: "0.2.0".into(), release_tag: None, source_url: "owner/repo".into() });
        assert_eq!(update_status_text(Some(&available), "0.1.0", true), "更新があります: v0.1.0 → v0.2.0");
        assert_eq!(update_status_text(Some(&Ok(UpdateStatus::UpToDate)), "0.1.0", true), "最新です");
        assert_eq!(update_status_text(Some(&Err("HTTP 404".into())), "0.1.0", true), "確認できませんでした: HTTP 404");
        assert_eq!(update_status_text(None, "0.1.0", true), "未確認");
        assert_eq!(update_status_text(None, "0.1.0", false), "GitHub からインストールしたプラグインのみ確認できます");
    }

    #[test]
    fn the_caption_font_button_names_the_os_default_font() {
        let label = default_caption_button_label(None);
        assert_eq!(label, format!("標準 ({})", prefs::default_caption_font_label()));
        if cfg!(windows) {
            assert_eq!(label, "標準 (Windows TV 丸ゴシック)");
        } else if cfg!(target_os = "macos") {
            assert_eq!(label, "標準 (Hiragino Maru Gothic ProN)");
        }
        assert_eq!(default_caption_button_label(Some("Hiragino Sans")), "標準 (Hiragino Sans)");
    }

    #[test]
    fn the_default_caption_font_is_the_first_installed_candidate() {
        let first = marin_player_core::prefs::DEFAULT_CAPTION_FONT_CANDIDATES[0];
        let second = marin_player_core::prefs::DEFAULT_CAPTION_FONT_CANDIDATES[1];
        // Installed names are matched ignoring case and returned as installed.
        let installed = vec!["Arial".to_owned(), second.to_lowercase(), first.to_owned()];
        assert_eq!(default_caption_font(&installed).as_deref(), Some(first));
        assert_eq!(default_caption_font(&installed[..2]), Some(second.to_lowercase()));
        // With no candidate installed, the platform's name is still used.
        assert_eq!(default_caption_font(&["Arial".to_owned()]).as_deref(), prefs::DEFAULT_CAPTION_FONT);
    }

    #[test]
    fn a_server_url_is_saved_on_its_own_and_clears_the_old_single_setting() {
        let legacy = Settings { recorder_kind: RecorderKind::EpgStation, recorder_url: Some("http://old:8888".into()), ..Settings::default() };
        let mut s = legacy.clone();
        set_server_url(&mut s, RecorderKind::KonomiTv, Some("http://konomi:7000".into()));
        assert_eq!((s.effective_konomitv_url(), s.effective_epgstation_url()), (Some("http://konomi:7000"), Some("http://old:8888")));
        set_server_url(&mut s, RecorderKind::EpgStation, Some("http://epg:8888".into()));
        assert_eq!((s.recorder_kind, s.recorder_url.as_deref(), s.effective_epgstation_url()), (RecorderKind::None, None, Some("http://epg:8888")));

        let mut s = legacy;
        set_server_url(&mut s, RecorderKind::EpgStation, None);
        assert_eq!((s.effective_epgstation_url(), s.recorder_kind), (None, RecorderKind::None));
    }

    #[test]
    fn every_category_has_a_sidebar_entry() {
        assert_eq!(Category::ALL.len(), 7);
        assert_eq!(Category::ALL[0], Category::Appearance);
        assert!(Category::ALL.contains(&Category::FileName));
        assert!(Category::ALL.contains(&Category::Plugins));
    }
}
