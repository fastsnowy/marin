//! The settings pages other than the shortcut editor.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::LazyLock;

use marin_capture::{DEFAULT_TEMPLATE, Meta, NameTemplate, Timestamp};
use marin_core::Pts90k;
use marin_player_core::prefs;
use marin_player_core::state::{self, Format, MAX_JPEG_QUALITY, MIN_JPEG_QUALITY, Settings, SinkCaptionMode, ToolbarItem};
use marin_source::{RecorderClient, RecorderKind, ServerUrl};
use nsh_core::element::scroll;
use nsh_core::prelude::*;

use super::model::{self, FontTarget};
use super::rows::{self, Probe, RowDrag, block, group_heading, item, note, probe_note, segmented};
use super::server::ServerKind;
use super::{CAPTURE_DIR, State, Test, edit, fonts, probe};
use crate::icons::{Icon, icon, toolbar_icon};
use crate::kit::{Action, button, switch, text_input};
use crate::theme::{ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, WARN, c};

const CAPTION_PREVIEW_TEXT: &str = "「字幕フォントのプレビュー ABC 123」";

static TEMP_DIR: LazyLock<String> = LazyLock::new(|| std::env::temp_dir().display().to_string());
static RECORD_DIR: LazyLock<String> = LazyLock::new(|| Settings::default().resolved_record_dir().display().to_string());

fn page() -> View {
    view()
}

fn seg<T: Copy + PartialEq + Send + 'static>(s: State, choices: &'static [(T, &'static str)], get: fn(&Settings) -> T, set: fn(&mut Settings, T)) -> AnyElement {
    let current = s.read(get);
    dynamic(move || {
        let on = current.get();
        segmented(choices.iter().map(|&(v, label)| (label.to_owned(), on == v, Rc::new(move || edit(move |st| set(st, v))) as Action)).collect())
    })
}

fn toggle(s: State, get: fn(&Settings) -> bool, flip: fn(&mut Settings)) -> AnyElement {
    let on = s.read(get);
    dynamic(move || switch(on.get(), move || edit(flip)))
}

/// A folder field with 参照 and 適用. An empty field means the default folder.
fn folder_row(value: Signal<String>, placeholder: &'static str, prompt: &'static str, save: fn(&mut Settings, Option<PathBuf>)) -> View {
    let apply = move || {
        let raw = value.get_untracked().trim().to_owned();
        edit(move |st| save(st, (!raw.is_empty()).then(|| PathBuf::from(raw))));
    };
    let browse = move || {
        rows::browse_folder(prompt, move |path| {
            value.set(path.display().to_string());
            edit(move |st| save(st, Some(path)));
        })
    };
    rows::field_row(
        text_input(value, placeholder, apply),
        vec![button("参照...", Some(Icon::FolderOpen), false, browse).into_element(), button("適用", Some(Icon::Check), true, apply).into_element()],
    )
}

fn caption_line(line: impl IntoReactive<SharedString>) -> Text {
    text(line).text_size(px(CAPTION)).text_color(c(TEXT_3)).truncate()
}

// --- 外観・フォント ----------------------------------------------------------

pub fn appearance(s: State) -> AnyElement {
    if s.fonts.with_untracked(Option::is_none) {
        let names = model::installed_font_names(fonts::installed());
        println!("settings: {} fonts", names.len());
        s.fonts.set(Some(Rc::new(names)));
    }
    let default_caption = computed(move || s.fonts.with(|f| f.as_deref().and_then(|f| prefs::resolve_default_caption_font(f)).map(str::to_owned)));
    let ui_font = s.read(|st| st.ui_font.clone().filter(|f| !f.trim().is_empty()));
    let caption_font = s.read(|st| st.caption_font.clone().filter(|f| !f.trim().is_empty()));
    let effective_caption = computed(move || {
        caption_font.get().or_else(|| default_caption.get()).or_else(|| s.view.with(|v| prefs::effective_caption_font(&v.settings).map(str::to_owned)))
    });
    let ui_label = computed(move || ui_font.get().unwrap_or_else(|| "システム標準".into()));
    let caption_label = computed(move || caption_font.get().unwrap_or_else(|| model::default_caption_button_label(default_caption.get().as_deref())));
    let preview_note = computed(move || model::caption_preview_note(caption_font.get().as_deref(), default_caption.get().as_deref(), ui_font.get().as_deref()));
    page()
        .child(group_heading("フォント"))
        .child(item("UI フォント", Some("設定・番組表・プレーヤーの文字に使うフォント"), font_button(s, FontTarget::Ui, ui_label, ui_font)))
        .child(font_picker(s, FontTarget::Ui, ui_font))
        .child(item("字幕フォント", Some("ARIB 字幕の表示に使うフォント"), font_button(s, FontTarget::Caption, caption_label, effective_caption)))
        .child(font_picker(s, FontTarget::Caption, caption_font))
        .child(block("字幕プレビュー", Some(note(move || preview_note.get()).into_element()), caption_preview(effective_caption)))
        .child(toolbar_editor(s))
        .into_element()
}

/// The height of a toolbar editor row, fixed so a drag knows which slot the pointer is over.
const TOOLBAR_ROW_H: f32 = 52.;

fn toolbar_editor(s: State) -> View {
    let entries = s.read(|st| {
        st.effective_toolbar_order()
            .into_iter()
            .map(|item| (item, st.is_toolbar_item_visible(item)))
            .collect::<Vec<_>>()
    });
    let customized = s.read(Settings::is_toolbar_customized);
    let drag = signal(None::<RowDrag>);
    // A drop holds the rows where they landed until the saved order comes back.
    effect(move || {
        entries.with(|_| ());
        drag.set(None);
    });
    view()
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .pt(px(22.))
                .pb(px(6.))
                .child(text("下部ツールバー").text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT_3)))
                .child(when(
                    move || customized.get(),
                    || button("デフォルトに戻す", Some(Icon::Back), false, || edit(Settings::reset_toolbar)).h(px(28.)).px(px(10.)),
                )),
        )
        .child(note("視聴ウインドウ右下のアイコンの並び順（上が左・下が右）と表示を切り替えます。行をドラッグして並べ替えます。設定アイコンは常に表示されます。"))
        .child(
            view()
                .mt(px(10.))
                .rounded(px(R_MD))
                .bg(c(FILL))
                .border_1()
                .border_color(c(BORDER))
                .overflow_hidden()
                .child(dynamic(move || {
                    let list = entries.get();
                    let len = list.len();
                    list.into_iter()
                        .enumerate()
                        .map(|(idx, (item, visible))| toolbar_row(item, visible, idx, len, drag))
                        .collect::<Vec<_>>()
                })),
        )
}

fn toolbar_row(item: ToolbarItem, visible: bool, idx: usize, len: usize, drag: Signal<Option<RowDrag>>) -> View {
    let fg = if visible { TEXT } else { TEXT_3 };
    let lifted = move || drag.get().is_some_and(|d| d.from == idx);
    let handle = view()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .cursor(move || if lifted() { Cursor::Grabbing } else { Cursor::Grab })
        .claim_touches(TouchClaim::on_start())
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| drag.set(Some(RowDrag { from: idx, dy: 0. })))
        .on_responder_move(move |e: &ResponderEvent| drag.set(Some(RowDrag { from: idx, dy: e.gesture.delta.y.0 })))
        .on_responder_release(move |e: &ResponderEvent| {
            let to = RowDrag { from: idx, dy: e.gesture.delta.y.0 }.to(len, TOOLBAR_ROW_H);
            if to == idx {
                drag.set(None);
            } else {
                println!("settings: toolbar {item:?} {idx} -> {to}");
                edit(move |st| st.move_toolbar_item(item, to));
            }
        })
        .on_responder_terminate(move |_: &ResponderEvent| drag.set(None))
        .child(icon(Icon::Grip, 15., TEXT_3))
        .child(
            view()
                .flex_none()
                .w(px(28.))
                .h(px(28.))
                .rounded_full()
                .bg(c(0xFFFFFF10))
                .items_center()
                .justify_center()
                .child(icon(toolbar_icon(item), 15., fg)),
        )
        .child(
            view()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(text(item.label()).text_size(px(BODY)).font_weight(FontWeight::MEDIUM).text_color(c(fg)))
                .child(text(item.description()).truncate().text_size(px(CAPTION)).text_color(c(TEXT_3))),
        );
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .h(px(TOOLBAR_ROW_H))
        .px(px(12.))
        .bg(move || c(if lifted() { FILL_ACTIVE } else { 0x00000000 }))
        .z_index(move || if lifted() { 1 } else { 0 })
        .style_with(move |st| st.translate_y(px(drag.get().map_or(0., |d| d.offset(idx, len, TOOLBAR_ROW_H)))))
        .map(|v| if idx + 1 == len { v } else { v.border_b_1().border_color(c(BORDER)) })
        .child(handle)
        .child(item.hideable().then(|| switch(visible, move || edit(move |st| st.set_toolbar_item_visible(item, !visible)))))
}

/// The button that shows the chosen font, in that font, and opens the picker under its row.
fn font_button(s: State, target: FontTarget, label: Memo<String>, font: Memo<Option<String>>) -> View {
    let open = computed(move || s.font_picker.get() == Some(target));
    view()
        .flex_row()
        .h(px(34.))
        .max_w(px(260.))
        .px(px(14.))
        .gap(px(7.))
        .items_center()
        .rounded(px(R_MD))
        .border_1()
        .border_color(c(BORDER))
        .bg(move || c(if open.get() { FILL_ACTIVE } else { FILL }))
        .hover(|st| st.bg(c(FILL_HOVER)))
        .cursor(Cursor::Pointer)
        .on_press(move || {
            let next = if s.font_picker.get_untracked() == Some(target) { None } else { Some(target) };
            s.font_search.set(String::new());
            s.font_picker.set(next);
        })
        .child(
            text(move || label.get())
                .truncate()
                .text_size(px(BODY))
                .text_color(c(TEXT))
                .font_family(move || SharedString::from(font.get().unwrap_or_default())),
        )
        .child(icon(Icon::ChevronDown, 13., TEXT_2))
}

/// The installed fonts, filtered by name, under the font's row while its picker is open.
fn font_picker(s: State, target: FontTarget, current: Memo<Option<String>>) -> AnyElement {
    let reset_label = match target {
        FontTarget::Ui => "システム標準に戻す",
        FontTarget::Caption => "OS標準に戻す",
    };
    when(
        move || s.font_picker.get() == Some(target),
        move || {
            let list = computed(move || {
                let query = s.font_search.get();
                s.fonts.with(|f| {
                    let fonts = f.as_deref().map(Vec::as_slice).unwrap_or(&[]);
                    let matches = model::filter_fonts(fonts, &query);
                    let count = model::font_count_label(matches.len(), !fonts.is_empty());
                    (matches.into_iter().take(model::FONT_LIST_LIMIT).cloned().collect::<Vec<_>>(), count)
                })
            });
            view()
                .mb(px(8.))
                .p(px(10.))
                .gap(px(8.))
                .rounded(px(R_MD))
                .bg(c(FILL))
                .border_1()
                .border_color(c(BORDER))
                .child(rows::field_row(
                    text_input(s.font_search, "フォント名で絞り込み", || {}).auto_focus(true),
                    vec![
                        button(reset_label, Some(Icon::Back), false, move || edit(move |st| model::set_font(st, target, None)))
                            .opacity(move || if current.with(Option::is_none) { 0.5_f32 } else { 1.0 })
                            .into_element(),
                    ],
                ))
                .child(scroll().max_h(px(260.)).child(dynamic(move || {
                    let on = current.get();
                    list.with(|(names, _)| names.iter().map(|name| font_row(name.clone(), on.as_deref() == Some(name.as_str()), target)).collect::<Vec<_>>())
                })))
                .child(caption_line(move || list.with(|(_, count)| count.clone())))
        },
    )
    .into_element()
}

fn font_row(name: String, on: bool, target: FontTarget) -> View {
    let pick = name.clone();
    view()
        .flex_row()
        .flex_none()
        .h(px(30.))
        .px(px(10.))
        .gap(px(8.))
        .items_center()
        .justify_between()
        .rounded(px(R_MD - 4.))
        .bg(c(if on { FILL_ACTIVE } else { 0x00000000 }))
        .hover(|st| st.bg(c(FILL_HOVER)))
        .cursor(Cursor::Pointer)
        .on_press(move || {
            let pick = pick.clone();
            println!("settings: font {target:?} {pick}");
            edit(move |st| model::set_font(st, target, Some(pick)));
        })
        .child(text(name.clone()).flex_1().truncate().text_size(px(BODY)).text_color(c(if on { TEXT } else { TEXT_2 })).font_family(name))
        .child(on.then(|| icon(Icon::Check, 13., ACCENT)))
}

/// A dark 16:9 frame with one line of sample caption text in `font`, with the drop shadow
/// captions get without a background colour.
fn caption_preview(font: Memo<Option<String>>) -> View {
    let family = move || SharedString::from(font.get().unwrap_or_default());
    let line = |color: u32| text(CAPTION_PREVIEW_TEXT).text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).whitespace_nowrap().text_color(c(color)).font_family(family);
    view()
        .w(px(384.))
        .h(px(216.))
        .rounded(px(R_MD))
        .overflow_hidden()
        .bg(c(0x07080CFF))
        .border_1()
        .border_color(c(BORDER))
        .child(
            view()
                .absolute()
                .left(px(0.))
                .right(px(0.))
                .bottom(px(24.))
                .items_center()
                .child(view().child(line(0x000000CC).absolute().left(px(1.5)).top(px(1.5))).child(line(0xFFFFFFFF))),
        )
}

// --- 接続・録画サーバー ------------------------------------------------------

/// Tests the URL in the field and saves it once it answers; the player then switches to it. An
/// empty field forgets the saved server.
fn apply_connection(s: State) {
    if s.connection.get_untracked().running() {
        return;
    }
    let url = s.server.complete();
    if url.is_empty() {
        let saved = s.view.with_untracked(|v| v.settings.mirakurun.as_deref().and_then(ServerKind::of));
        if saved.is_some_and(|saved| saved != s.server.kind.get_untracked()) {
            s.connection.set(Probe::Done(Err("サーバーの URL を入力してください".into())));
            return;
        }
        edit(|st| st.mirakurun = None);
        s.connection.set(Probe::Done(Ok("接続設定をクリアしました".into())));
        return;
    }
    if let Err(e) = ServerUrl::parse(&url) {
        s.connection.set(Probe::Done(Err(format!("URLが不正です: {e}"))));
        return;
    }
    s.connection.set(Probe::Running);
    let core = super::core();
    probe(Test::Mirakurun, move || {
        let services = marin_player_core::player::probe_server(&url).map_err(|e| format!("接続エラー: {e}"))?;
        core.edit(true, move |st| st.mirakurun = Some(url));
        Ok(format!("接続しました（テレビ {services} サービス）"))
    });
}

/// Asks the server for its version and saves its URL once it answers.
fn apply_server(s: State, kind: RecorderKind, test: Test) {
    let (field, status) = if kind == RecorderKind::KonomiTv { s.konomitv } else { s.epgstation };
    if status.get_untracked().running() {
        return;
    }
    let url = field.get_untracked().trim().to_owned();
    if url.is_empty() {
        status.set(Probe::Done(Err("URL を入力してください".into())));
        return;
    }
    let client = match RecorderClient::new(kind, &url) {
        Ok(client) => client,
        Err(e) => {
            status.set(Probe::Done(Err(format!("URLが不正です: {e}"))));
            return;
        }
    };
    status.set(Probe::Running);
    let core = super::core();
    probe(test, move || {
        let info = marin_player_core::tokio_runtime().block_on(client.probe()).map_err(|e| format!("接続エラー: {e}"))?;
        core.edit(true, move |st| model::set_server_url(st, kind, Some(url)));
        Ok(model::recorder_connected_label(&info))
    });
}

pub fn connection(s: State) -> AnyElement {
    let both = s.read(|st| st.effective_epgstation_url().is_some() && st.effective_konomitv_url().is_some());
    let running = computed(move || s.connection.get().running());
    page()
        .child(group_heading("視聴サーバー"))
        .child(item("サーバーの種類", None, s.server.kinds(s.connection)))
        .child(block(
            "サーバー URL",
            Some(note("接続を確認してから保存し、プレーヤーをこのサーバーに切り替えます。空にして適用すると設定を消去します").into_element()),
            view()
                .gap(px(8.))
                .child(rows::field_row(
                    s.server.input(move || apply_connection(s)),
                    vec![
                        button("接続テスト＆適用", Some(Icon::Check), true, move || apply_connection(s))
                            .opacity(move || if running.get() { 0.5_f32 } else { 1.0 })
                            .into_element(),
                    ],
                ))
                .child(probe_note(s.connection))
                .child(s.server.requirements()),
        ))
        .child(group_heading("録画サーバー"))
        .child(server(s, RecorderKind::EpgStation, Test::EpgStation, "番組表からの録画予約と録画一覧の取得に使用します"))
        .child(server(s, RecorderKind::KonomiTv, Test::KonomiTv, "録画一覧の再生と CM チャプター情報の取得に使用します"))
        .child(when(
            move || both.get(),
            || {
                view()
                    .mt(px(12.))
                    .p(px(10.))
                    .flex_row()
                    .items_start()
                    .gap(px(8.))
                    .rounded(px(R_MD))
                    .bg(c(ACCENT_SOFT))
                    .child(icon(Icon::Network, 13., ACCENT))
                    .child(text(model::BOTH_SERVERS_NOTE).flex_1().text_size(px(SMALL)).text_color(c(TEXT)))
            },
        ))
        .into_element()
}

/// One recording server: its URL, 接続テスト＆適用, and 解除 while it is set up.
fn server(s: State, kind: RecorderKind, test: Test, description: &'static str) -> View {
    let (field, status) = if kind == RecorderKind::KonomiTv { s.konomitv } else { s.epgstation };
    let saved = s.read(move |st| model::server_url(st, kind).map(str::to_owned));
    let running = computed(move || status.get().running());
    block(
        model::recorder_name(kind),
        Some(note(description).into_element()),
        view()
            .gap(px(8.))
            .child(rows::field_row(
                text_input(field, model::recorder_placeholder(kind), move || apply_server(s, kind, test)),
                vec![
                    button("接続テスト＆適用", Some(Icon::Check), true, move || apply_server(s, kind, test))
                        .opacity(move || if running.get() { 0.5_f32 } else { 1.0 })
                        .into_element(),
                    when(
                        move || saved.with(Option::is_some),
                        move || {
                            button("解除", Some(Icon::Close), false, move || {
                                edit(move |st| model::set_server_url(st, kind, None));
                                status.set(Probe::Done(Ok(format!("{} の設定を解除しました", model::recorder_name(kind)))));
                            })
                        },
                    )
                    .into_element(),
                ],
            ))
            .child(probe_note(status))
            .child(dynamic(move || saved.get().map(|url| caption_line(format!("保存済み: {url}"))))),
    )
}

// --- 再生・タイムシフト ------------------------------------------------------

pub fn playback(s: State) -> AnyElement {
    let retained = computed(move || s.view.with(|v| v.buffer.map(|(secs, mb)| model::retained_label(secs, mb))));
    let in_use = s.read(|st| format!("使用中: {}（次回選局から反映）", st.resolved_buffer_dir().display()));
    page()
        .child(group_heading("タイムシフト"))
        .child(block(
            "バッファ容量",
            Some(note("次回選局から反映されます").into_element()),
            view()
                .gap(px(8.))
                .child(view().flex_row().child(seg(s, model::TIMESHIFT_PRESETS, |st| st.clamped_timeshift_buffer_mb(), |st, v| st.timeshift_buffer_mb = v)))
                .child(dynamic(move || retained.get().map(note))),
        ))
        .child(block(
            "バッファ保存先",
            Some(note(move || in_use.get()).into_element()),
            folder_row(s.buffer_dir, &TEMP_DIR, "タイムシフトバッファ保存先フォルダを選択", |st, p| st.buffer_dir = p),
        ))
        .child(item(
            "シーク移動幅",
            Some("戻る・進むで移動する秒数"),
            seg(s, model::SEEK_STEP_PRESETS, |st| st.clamped_seek_step_secs(), |st, v| st.seek_step_secs = v),
        ))
        .child(group_heading("再生"))
        .child(item(
            "自動 CM スキップ",
            Some("チャプター情報がある録画・TS 再生時に CM 区間を自動でスキップする"),
            toggle(s, |st| st.auto_skip_cm, |st| st.auto_skip_cm = !st.auto_skip_cm),
        ))
        .child(item("字幕を表示", Some("放送に字幕があるときに表示する"), toggle(s, |st| st.captions, |st| st.captions = !st.captions)))
        .child(group_heading("ウィンドウ"))
        .child(item(
            "操作バーを隠すまでの時間",
            Some("マウスが止まってから操作バーを隠すまで"),
            seg(s, model::CONTROLS_HIDE_PRESETS, |st| st.clamped_controls_hide_ms(), |st, v| st.controls_hide_ms = v),
        ))
        .child(item("常に最前面に表示", None, toggle(s, |st| st.always_on_top, |st| st.always_on_top = !st.always_on_top)))
        .child(group_heading("診断ログ"))
        .child(block(
            "ログ保存先",
            Some(
                note(format!(
                    "実行ログ (marin.log) とエラー・クラッシュログ (crash.log) の出力先: {}",
                    state::logs_dir().display()
                ))
                .into_element(),
            ),
            view()
                .flex_row()
                .child(button("ログフォルダを開く", Some(Icon::FolderOpen), false, crate::log::open_logs_dir)),
        ))
        .into_element()
}

// --- 録画・キャプチャ --------------------------------------------------------

pub fn capture(s: State) -> AnyElement {
    let record_in_use = s.read(|st| format!("使用中: {}", st.resolved_record_dir().display()));
    let capture_in_use = s.read(|st| format!("使用中: {}", prefs::Prefs::new(st.clone(), None).capture_dir().display()));
    let jpeg = s.read(|st| st.format == Format::Jpeg);
    let sink = s.read(|st| (st.sink_caption_mode == SinkCaptionMode::FollowSave).then(|| model::caption_mode_label(st.effective_sink_caption_mode())));
    page()
        .child(group_heading("録画"))
        .child(block(
            "録画保存先",
            Some(note(move || record_in_use.get()).into_element()),
            folder_row(s.record_dir, &RECORD_DIR, "録画保存先フォルダを選択", |st, p| st.record_dir = p),
        ))
        .child(item(
            "シリーズごとにフォルダ分けして録画",
            Some("録画フォルダ配下にシリーズ名のサブフォルダを作成して保存する"),
            toggle(s, |st| st.record_by_series, |st| st.record_by_series = !st.record_by_series),
        ))
        .child(item(
            "番組終了で録画を停止",
            Some("録画開始時に放送中だった番組が終わると停止する"),
            toggle(s, |st| st.record_stop_at_program_end, |st| st.record_stop_at_program_end = !st.record_stop_at_program_end),
        ))
        .child(group_heading("キャプチャ"))
        .child(item("保存形式", None, seg(s, &[(Format::Png, "PNG"), (Format::Jpeg, "JPEG")], |st| st.format, |st, v| st.format = v)))
        .child(when(move || jpeg.get(), move || item("JPEG 品質", Some("50–100。数値が大きいほど高画質でファイルが大きくなります"), jpeg_quality(s))))
        .child(item("出力サイズ", None, seg(s, model::CAPTURE_SIZE_CHOICES, |st| st.capture_size, |st, v| st.capture_size = v)))
        .child(item(
            "字幕の焼き込み",
            Some("キャプチャ保存・コピー時に放送字幕を画像へ焼き込む（両方は字幕あり/なしの2枚を保存）"),
            seg(s, model::CAPTION_MODE_CHOICES, |st| st.capture_caption_mode, |st, v| st.capture_caption_mode = v),
        ))
        .child(item(
            "外部送信の字幕",
            Some("送信プラグインへ渡す画像の字幕設定"),
            view()
                .items_end()
                .gap(px(4.))
                .child(seg(s, model::SINK_CAPTION_MODE_CHOICES, |st| st.sink_caption_mode, |st, v| st.sink_caption_mode = v))
                .child(dynamic(move || sink.get().map(|label| caption_line(format!("現在: {label}"))))),
        ))
        .child(item("保存時にクリップボードへコピー", None, toggle(s, |st| st.copy_on_save, |st| st.copy_on_save = !st.copy_on_save)))
        .child(block(
            "キャプチャ保存先",
            None,
            view()
                .gap(px(6.))
                .child(folder_row(s.capture_dir, &CAPTURE_DIR, "キャプチャ保存先フォルダを選択", |st, p| st.capture_dir = p))
                .child(caption_line(move || capture_in_use.get())),
        ))
        .into_element()
}

fn jpeg_quality(s: State) -> View {
    let quality = s.read(|st| st.clamped_jpeg_quality());
    view()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(dynamic(move || {
            let on = quality.get();
            segmented(
                model::JPEG_QUALITY_PRESETS
                    .iter()
                    .map(|&q| (q.to_string(), on == q, Rc::new(move || edit(move |st| st.jpeg_quality = q)) as Action))
                    .collect(),
            )
        }))
        .child(button("−", None, false, || edit(|st| st.jpeg_quality = st.clamped_jpeg_quality().saturating_sub(5).max(MIN_JPEG_QUALITY))).h(px(26.)).px(px(8.)))
        .child(text(move || quality.get().to_string()).w(px(30.)).text_size(px(SMALL)).text_color(c(TEXT)))
        .child(button("+", None, false, || edit(|st| st.jpeg_quality = st.clamped_jpeg_quality().saturating_add(5).min(MAX_JPEG_QUALITY))).h(px(26.)).px(px(8.)))
}

// --- ファイル名 --------------------------------------------------------------

/// What the file name preview fills the template with: what plays, else a sample programme.
fn preview_meta(s: State) -> Meta {
    let (service, program, time) = s.view.with(|v| v.meta.clone());
    if program.is_some() || service.is_some() {
        let mut meta = Meta {
            work: program.as_deref().map(marin_core::title::extract_series_title),
            episode: program.as_deref().and_then(marin_core::title::extract_episode),
            program,
            service,
            broadcast_time: time.or_else(|| Some(Timestamp::now())),
            ..Meta::default()
        };
        #[cfg(feature = "js")]
        if let Some(enrichment) = s.plugins.listing.with(|l| l.enrichment.clone()) {
            crate::plugins::convert::fill_meta(&mut meta, &enrichment);
        }
        return meta;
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

pub fn file_name(s: State) -> AnyElement {
    // Saves only what the user types here, not the text the field held when the page opened.
    let seen = std::cell::RefCell::new(s.template.get_untracked());
    effect(move || {
        let raw = s.template.get();
        if *seen.borrow() == raw {
            return;
        }
        seen.replace(raw.clone());
        if NameTemplate::parse(&raw).is_ok() && s.view.with_untracked(|v| v.settings.file_name_template != raw) {
            edit(move |st| st.file_name_template = raw);
        }
    });
    let preview = computed(move || {
        let raw = s.template.get();
        let format: marin_capture::Format = s.view.with(|v| v.settings.format).into();
        NameTemplate::parse(&raw).map(|t| t.render(&preview_meta(s), Pts90k::new(900_090), Timestamp::now(), format).display().to_string()).map_err(|e| e.to_string())
    });
    let chips = model::TEMPLATE_CHIPS.iter().map(|&(token, desc)| {
        view()
            .flex_none()
            .h(px(26.))
            .px(px(10.))
            .justify_center()
            .rounded_full()
            .bg(c(FILL))
            .border_1()
            .border_color(c(BORDER))
            .hover(|st| st.bg(c(FILL_HOVER)))
            .cursor(Cursor::Pointer)
            .on_press(move || s.template.update(|t| t.push_str(token)))
            .child(text(format!("{token} ({desc})")).text_size(px(SMALL)).text_color(c(TEXT_2)))
    });
    let template_control = view()
        .gap(px(8.))
        .child(rows::field_row(
            text_input(s.template, DEFAULT_TEMPLATE, || {}),
            vec![
                when(
                    move || s.template.get() != DEFAULT_TEMPLATE,
                    move || button("デフォルトに戻す", Some(Icon::Back), false, move || s.template.set(DEFAULT_TEMPLATE.to_owned())).h(px(30.)),
                )
                .into_element(),
            ],
        ))
        .child(dynamic(move || match preview.get() {
            Ok(path) => view()
                .p(px(12.))
                .gap(px(4.))
                .rounded(px(R_MD - 4.))
                .bg(c(FILL))
                .border_1()
                .border_color(c(BORDER))
                .child(text("保存パスのプレビュー").text_size(px(CAPTION)).text_color(c(TEXT_3)))
                .child(text(path).text_size(px(BODY)).text_color(c(TEXT))),
            Err(e) => view()
                .p(px(12.))
                .flex_row()
                .items_start()
                .gap(px(8.))
                .rounded(px(R_MD - 4.))
                .bg(c(0xFFB34014))
                .border_1()
                .border_color(c(WARN))
                .child(icon(Icon::Alert, 14., WARN))
                .child(text(format!("{e}（有効なテンプレートになるまで保存されません）")).flex_1().text_size(px(SMALL)).text_color(c(WARN))),
        }));
    page()
        .child(group_heading("キャプチャのファイル名"))
        .child(block(
            "テンプレート",
            Some(note("拡張子 (.png / .jpg) は保存形式に応じて自動で付きます。/ でサブフォルダを分けられます").into_element()),
            template_control,
        ))
        .child(block(
            "変数",
            Some(note("クリックするとテンプレートの末尾に追加します").into_element()),
            view().flex_row().flex_wrap().gap(px(6.)).child(chips.collect::<Vec<_>>()),
        ))
        .into_element()
}

// --- 情報 --------------------------------------------------------------------

#[cfg(feature = "js")]
pub fn about(s: State) -> AnyElement {
    let check = move || {
        if s.update.get_untracked().running() {
            return;
        }
        s.update.set(Probe::Running);
        probe(Test::Update, || crate::update::check().map(|u| crate::update::summary(&u)));
    };
    let install = move || {
        if s.update.get_untracked().running() {
            return;
        }
        s.update.set(Probe::Running);
        let core = super::core();
        probe(Test::Update, move || crate::update::install(|| core.snapshot().record_label.is_some()).map(|i| i.message()));
    };
    let releases = || crate::plugins::open_url("https://github.com/fastsnowy/marin/releases/latest");
    page()
        .child(group_heading("marin"))
        .child(item("バージョン", None, text(crate::update::version()).text_size(px(BODY)).text_color(c(TEXT_2))))
        .child(block(
            "アップデートを確認",
            None,
            view()
                .gap(px(10.))
                .child(
                    view()
                        .flex_row()
                        .gap(px(8.))
                        .child(button("最新版を確認", Some(Icon::Search), true, check))
                        .child(button("更新して再起動", Some(Icon::Save), false, install))
                        .child(button("リリースページを開く", Some(Icon::Network), false, releases)),
                )
                .child(probe_note(s.update)),
        ))
        .child(item(
            "起動時に更新を確認",
            Some("起動の数秒後に GitHub の最新リリースを確認し、新しいバージョンがあればプレイヤーに通知する"),
            toggle(s, |st| st.check_updates_at_start, |st| st.check_updates_at_start = !st.check_updates_at_start),
        ))
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dragged_row_drops_into_the_slot_under_it_and_the_rows_between_make_room() {
        let len = 5;
        let down = RowDrag { from: 1, dy: 2.4 * TOOLBAR_ROW_H };
        assert_eq!(down.to(len, TOOLBAR_ROW_H), 3);
        assert_eq!(
            (0..len).map(|i| down.offset(i, len, TOOLBAR_ROW_H)).collect::<Vec<_>>(),
            [0., 2.4 * TOOLBAR_ROW_H, -TOOLBAR_ROW_H, -TOOLBAR_ROW_H, 0.]
        );

        let up = RowDrag { from: 3, dy: -3.6 * TOOLBAR_ROW_H };
        assert_eq!(up.to(len, TOOLBAR_ROW_H), 0);
        // The dragged row stops at the top edge; every row above it moves down one.
        assert_eq!(
            (0..len).map(|i| up.offset(i, len, TOOLBAR_ROW_H)).collect::<Vec<_>>(),
            [TOOLBAR_ROW_H, TOOLBAR_ROW_H, TOOLBAR_ROW_H, -3. * TOOLBAR_ROW_H, 0.]
        );

        let nudge = RowDrag { from: 2, dy: 0.3 * TOOLBAR_ROW_H };
        assert_eq!(nudge.to(len, TOOLBAR_ROW_H), 2);
        assert_eq!(RowDrag { from: 4, dy: 9. * TOOLBAR_ROW_H }.to(len, TOOLBAR_ROW_H), 4);
    }
}

