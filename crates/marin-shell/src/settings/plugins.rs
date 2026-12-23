//! The プラグイン page: the installed plugins with their switch, version, capabilities, commands
//! and the settings form their manifest's schema declares; installing from a GitHub repository's
//! latest release (after showing what it may reach) or, in developer mode, from a built folder;
//! updating to a newer release; and removing one.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use marin_player_core::keymap::{self, Os};
use marin_plugins::settings::{SettingField, SettingType};
use nsh_core::JsonValue;
use nsh_core::element::Input;
use nsh_core::prelude::*;
use serde_json::Map;

use super::State;
use super::rows::{self, RowDrag, block, group_heading, item, note, segmented};
use crate::filters::rank;
use crate::icons::{Icon, icon};
use crate::kit::{Action, badge, button, popup_at_press, switch, text_input};
use crate::plugins::{Item, Listing, Preview, host};
use crate::theme::{ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, WARN, c};

/// What the page shows besides the listing: the last action's result and the repository typed.
#[derive(Clone, Copy)]
pub struct PageState {
    pub listing: Signal<Arc<Listing>>,
    pub result: Signal<Option<Result<String, String>>>,
    /// The plugin whose 削除 was pressed once; a second press removes it.
    pub removing: Signal<Option<String>>,
    repo: Signal<String>,
    /// The host's last notice shown, so each shows once.
    seen: Signal<Option<u64>>,
}

impl PageState {
    pub fn new() -> PageState {
        let listing = listing();
        let seen = listing.notice.as_ref().map(|(n, _)| *n);
        PageState { listing: signal(listing), result: signal(None), removing: signal(None), repo: signal(String::new()), seen: signal(seen) }
    }

    pub fn refresh(self) {
        let listing = listing();
        if let Some((n, result)) = &listing.notice
            && self.seen.get_untracked() != Some(*n)
        {
            self.seen.set(Some(*n));
            self.result.set(Some(result.clone()));
        }
        self.listing.set(listing);
    }

    fn done(self, what: &str, result: Result<String, String>) {
        println!("settings: plugin {what} {result:?}");
        self.result.set(Some(result));
        self.refresh();
    }
}

fn listing() -> Arc<Listing> {
    host().map(|h| h.listing()).unwrap_or_default()
}

pub fn page(s: State) -> AnyElement {
    let p = s.plugins;
    let dev_mode = computed(move || p.listing.with(|l| l.dev_mode));
    // The cards are built again only when a plugin changes, not on every listing broadcast.
    let plugins = computed(move || p.listing.with(|l| l.plugins.clone()));
    let add = move || {
        let input = p.repo.get_untracked();
        if input.trim().is_empty() {
            return;
        }
        p.result.set(None);
        if let Some(h) = host() {
            println!("settings: plugin add {input}");
            h.request_preview(input);
        }
    };
    let install = view()
        .flex_row()
        .gap(px(8.))
        .child(view().flex_1().child(text_input(p.repo, "owner/repo、owner/repo/<プラグイン名> または GitHub の URL", add)))
        .child(button("追加", Some(Icon::FilePlus), true, add))
        .child(dynamic(move || {
            let on = dev_mode.get();
            button("フォルダを追加...", Some(Icon::FolderOpen), false, move || pick_folder(p)).opacity(if on { 1.0 } else { 0.5 })
        }));
    view()
        .child(group_heading("インストール"))
        .child(block(
            "プラグインを追加",
            Some(note("GitHub リポジトリの最新リリースからインストールします（owner/repo、owner/repo/<プラグイン名> または URL）。ビルド済みのフォルダは開発者モードでのみ読み込めます").into_element()),
            view().gap(px(10.)).child(install).child(busy_note(p)).child(result_note(p)).child(preview_prompt(p)),
        ))
        .child(item(
            "開発者モード",
            Some("ビルド済みのプラグインフォルダ（plugins-dev）を読み込みます"),
            dynamic(move || {
                let on = dev_mode.get();
                switch(on, move || {
                    if let Some(h) = host() {
                        h.set_dev_mode(!on);
                    }
                    p.refresh();
                })
            }),
        ))
        .child(group_heading("インストール済み"))
        .child(view().flex_row().child(button("更新を確認", None, false, move || {
            p.result.set(None);
            if let Some(h) = host() {
                h.check_updates(true);
            }
        })))
        .child(dynamic(move || {
            let plugins = plugins.get();
            if plugins.is_empty() {
                return vec![view().py(px(12.)).child(note("インストールされているプラグインはありません")).into_element()];
            }
            plugins.iter().map(|item| card(s, item.clone())).collect()
        }))
        .child(plugin_order_section(p))
        .into_element()
}

/// The enabled plugins in the order they load and their filters run, as `host.json` keeps it:
/// dragged into place like the toolbar's rows. A plugin the order leaves out follows the ones it
/// names, by id.
fn plugin_order_section(p: PageState) -> AnyElement {
    let drag = signal(None::<RowDrag>);
    // A drop holds the rows where they landed until the saved order comes back.
    effect(move || {
        p.listing.with(|_| ());
        drag.set(None);
    });
    view()
        .child(group_heading("プラグインの順序"))
        .child(note("上から順に読み込み、フィルタを適用します"))
        .child(dynamic(move || {
            let listing = p.listing.get();
            let mut plugins: Vec<Item> = listing.plugins.iter().filter(|p| p.enabled).cloned().collect();
            plugins.sort_by(|a, b| rank(&listing.plugin_order, &a.id).cmp(&rank(&listing.plugin_order, &b.id)));
            if plugins.is_empty() {
                return view().py(px(12.)).child(note("有効にしたプラグインがここに並びます")).into_element();
            }
            let ids: Vec<String> = plugins.iter().map(|p| p.id.clone()).collect();
            let len = ids.len();
            view()
                .mt(px(10.))
                .rounded(px(R_MD))
                .bg(c(FILL))
                .border_1()
                .border_color(c(BORDER))
                .overflow_hidden()
                .child(plugins.into_iter().enumerate().map(|(index, item)| plugin_row(item, index, len, ids.clone(), drag)).collect::<Vec<_>>())
                .into_element()
        }))
        .into_element()
}

/// The height of a plugin-order row, fixed so a drag knows which slot the pointer is over.
const PLUGIN_ROW_H: f32 = 52.;

fn plugin_row(item: Item, index: usize, len: usize, ids: Vec<String>, drag: Signal<Option<RowDrag>>) -> View {
    let lifted = move || drag.get().is_some_and(|d| d.from == index);
    let detail = if item.filters.is_empty() { item.id.clone() } else { format!("{}: {}", item.id, item.filters.join("、")) };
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
        .on_responder_grant(move |_: &ResponderEvent| drag.set(Some(RowDrag { from: index, dy: 0. })))
        .on_responder_move(move |e: &ResponderEvent| drag.set(Some(RowDrag { from: index, dy: e.gesture.delta.y.0 })))
        .on_responder_release(move |e: &ResponderEvent| {
            let to = RowDrag { from: index, dy: e.gesture.delta.y.0 }.to(len, PLUGIN_ROW_H);
            if to == index || !move_plugin(ids.clone(), index, to) {
                drag.set(None);
            } else {
                println!("settings: plugin order {index} -> {to}");
            }
        })
        .on_responder_terminate(move |_: &ResponderEvent| drag.set(None))
        .child(icon(Icon::Grip, 15., TEXT_3))
        .child(text(format!("{}", index + 1)).w(px(20.)).flex_none().text_size(px(SMALL)).text_color(c(TEXT_3)))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(text(item.name.clone()).truncate().text_size(px(SMALL)).text_color(c(TEXT)))
                .child(text(detail).truncate().text_size(px(CAPTION)).text_color(c(TEXT_3))),
        );
    view()
        .flex_row()
        .items_center()
        .h(px(PLUGIN_ROW_H))
        .px(px(12.))
        .bg(move || c(if lifted() { FILL_ACTIVE } else { 0x00000000 }))
        .z_index(move || if lifted() { 1 } else { 0 })
        .style_with(move |st| st.translate_y(px(drag.get().map_or(0., |d| d.offset(index, len, PLUGIN_ROW_H)))))
        .map(|v| if index + 1 == len { v } else { v.border_b_1().border_color(c(BORDER)) })
        .child(handle)
}

/// Moves `from`'s plugin to `to` in `ids` and saves the order, returning `false` when no host is
/// present.
fn move_plugin(ids: Vec<String>, from: usize, to: usize) -> bool {
    let order = reorder_ids(ids, from, to);
    let Some(h) = host() else { return false };
    println!("settings: plugin order {order:?}");
    h.set_plugin_order(order);
    true
}

/// Moves `from`'s id to `to` while shifting the ids in between, matching `RowDrag::offset`.
fn reorder_ids(mut ids: Vec<String>, from: usize, to: usize) -> Vec<String> {
    if from < ids.len() {
        let id = ids.remove(from);
        ids.insert(to.min(ids.len()), id);
    }
    ids
}

fn result_note(p: PageState) -> AnyElement {
    dynamic(move || {
        let (line, color, glyph) = match p.result.get()? {
            Ok(m) => (m, ACCENT, Icon::Check),
            Err(m) => (m, WARN, Icon::Alert),
        };
        Some(view().flex_row().items_start().gap(px(6.)).child(icon(glyph, 13., color)).child(text(line).flex_1().text_size(px(SMALL)).text_color(c(color))))
    })
}

fn busy_note(p: PageState) -> AnyElement {
    dynamic(move || p.listing.with(|l| l.busy).then(|| note("GitHub に問い合わせています...")))
}

/// What a release brings, before it is installed: the plugin, where it comes from and what it may
/// reach (for an update, what it may newly reach).
fn preview_prompt(p: PageState) -> AnyElement {
    dynamic(move || {
        let preview: Preview = p.listing.with(|l| l.preview.clone())?;
        let none = || vec!["なし（自分のデータフォルダのみ）".to_owned()];
        let (title, rows, action) = match &preview.installed {
            Some(old) => (
                format!("{} を {old} から {} に更新します", preview.manifest.name, preview.manifest.version),
                vec![("ID", preview.manifest.id.clone()), ("リポジトリ", format!("{} ({})", preview.repo, preview.release.tag)), ("新しい権限", preview.added.join("\n"))],
                "更新",
            ),
            None => (
                format!("{} {} をインストールします", preview.manifest.name, preview.manifest.version),
                vec![
                    ("ID", preview.manifest.id.clone()),
                    ("リポジトリ", format!("{} ({})", preview.repo, preview.release.tag)),
                    ("権限", if preview.capabilities.is_empty() { none() } else { preview.capabilities.clone() }.join("\n")),
                    ("宣言不要", crate::plugins::store::ALWAYS.to_owned()),
                ],
                "インストール",
            ),
        };
        Some(
            view()
                .p(px(14.))
                .gap(px(8.))
                .rounded(px(R_MD))
                .bg(c(FILL))
                .border_1()
                .border_color(c(BORDER))
                .child(text(title).text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
                .child(note("marin はプラグインの中身を確認していません。信頼できるリポジトリのものだけをインストールしてください。"))
                .child(fields(rows))
                .child(
                    view()
                        .flex_row()
                        .gap(px(8.))
                        .pt(px(4.))
                        .child(button(action, Some(Icon::Check), true, move || {
                            if let Some(h) = host() {
                                println!("settings: plugin install confirmed");
                                h.confirm_preview();
                            }
                        }))
                        .child(button("キャンセル", None, false, move || {
                            println!("settings: plugin install declined");
                            if let Some(h) = host() {
                                h.cancel_preview();
                            }
                        })),
                ),
        )
    })
}

fn fields(rows: Vec<(&'static str, String)>) -> View {
    view().gap(px(4.)).child(
        rows.into_iter()
            .map(|(key, value)| {
                view()
                    .flex_row()
                    .gap(px(10.))
                    .child(text(key).w(px(80.)).flex_none().text_size(px(CAPTION)).text_color(c(TEXT_3)))
                    .child(text(value).flex_1().min_w_0().text_size(px(SMALL)).text_color(c(TEXT)))
            })
            .collect::<Vec<_>>(),
    )
}

fn pick_folder(p: PageState) {
    if !p.listing.with_untracked(|l| l.dev_mode) {
        p.done("install", Err("フォルダから読み込むには開発者モードをオンにしてください".into()));
        return;
    }
    rows::browse_folder("ビルド済みのプラグインフォルダを選択", move |path| {
        let result = host().ok_or("no plugin host".to_owned()).and_then(|h| h.install_folder(&path));
        p.done("install", result.map(|id| format!("{id} を開発者モードで読み込みました")));
    });
}

/// One installed plugin: what it is and may reach, its switch, its commands and its settings.
fn card(s: State, item: Item) -> AnyElement {
    let p = s.plugins;
    let id = item.id.clone();
    let enabled = item.enabled;
    let toggle_id = id.clone();
    let remove_id = id.clone();
    let confirming = computed({
        let id = id.clone();
        move || p.removing.get().as_deref() == Some(id.as_str())
    });
    let mut badges = vec![badge(&format!("v{}", item.version), TEXT_2, FILL).into_element()];
    if item.dev {
        badges.push(badge("開発", WARN, 0xFFB34022).into_element());
    }
    if item.bundled {
        badges.push(badge("同梱", TEXT_2, FILL).into_element());
    }
    if item.running {
        badges.push(badge("実行中", ACCENT, ACCENT_SOFT).into_element());
    }
    let header = view()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .child(text(item.name.clone()).min_w_0().truncate().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
                        .child(badges),
                )
                .child(text(item.id.clone()).min_w_0().truncate().text_size(px(CAPTION)).text_color(c(TEXT_3))),
        )
        .child(item.update.clone().map(|version| {
            let id = id.clone();
            button(&format!("更新 ({version})"), Some(Icon::Check), true, move || {
                p.result.set(None);
                if let Some(h) = host() {
                    println!("settings: plugin update {id}");
                    h.update(&id);
                }
            })
            .h(px(28.))
        }))
        .child(switch(enabled, move || {
            if let Some(h) = host() {
                println!("settings: plugin {toggle_id} enabled={}", !enabled);
                h.set_enabled(&toggle_id, !enabled);
            }
            p.refresh();
        }))
        .child((!item.bundled).then(|| dynamic(move || {
            let confirm = confirming.get();
            let remove_id = remove_id.clone();
            button(if confirm { "本当に削除" } else { "削除" }, Some(Icon::Close), false, move || {
                if !confirm {
                    p.removing.set(Some(remove_id.clone()));
                    return;
                }
                p.removing.set(None);
                let result = host().ok_or("no plugin host".to_owned()).and_then(|h| h.uninstall(&remove_id));
                p.done("uninstall", result.map(|()| format!("{remove_id} を削除しました")));
            })
            .h(px(28.))
        })));
    let caps = if item.capabilities.is_empty() { "なし（自分のデータフォルダのみ）".to_owned() } else { item.capabilities.join("、") };
    let mut info = vec![("権限", caps), ("宣言不要", crate::plugins::store::ALWAYS.to_owned())];
    if let Some(repo) = &item.repo {
        info.push(("リポジトリ", repo.clone()));
    }
    if !item.panels.is_empty() || !item.overlays.is_empty() {
        let views: Vec<String> = item.panels.iter().map(|v| format!("パネル「{}」", v.title)).chain(item.overlays.iter().map(|(_, t)| format!("オーバーレイ「{t}」"))).collect();
        info.push(("表示", views.join("、")));
    }
    if !item.filters.is_empty() {
        info.push(("フィルタ", item.filters.join("、")));
    }
    if !item.filter_errors.is_empty() {
        info.push(("使えないフィルタ", item.filter_errors.join("\n")));
    }
    let commands: Vec<String> = s.view.with_untracked(|v| {
        let listing = Listing { plugins: vec![Item { enabled: true, ..item.clone() }], ..Listing::default() };
        listing
            .bindings()
            .iter()
            .map(|b| {
                let keys: Vec<String> = keymap::effective_plugin_command_keys(&v.settings, b).iter().map(|k| keymap::format_key(k, Os::current())).collect();
                if keys.is_empty() { b.label.clone() } else { format!("{}（{}）", b.label, keys.join(" / ")) }
            })
            .collect()
    });
    if !commands.is_empty() {
        info.push(("コマンド", commands.join("、")));
    }
    view()
        .mt(px(10.))
        .p(px(14.))
        .gap(px(10.))
        .rounded(px(R_MD))
        .bg(c(FILL))
        .border_1()
        .border_color(c(BORDER))
        .child(header)
        .child(item.description.clone().map(|d| note(d).into_element()))
        .child(fields(info))
        .child(item.error.clone().map(|e| {
            view().flex_row().items_start().gap(px(6.)).child(icon(Icon::Alert, 13., WARN)).child(text(e).flex_1().text_size(px(SMALL)).text_color(c(WARN)))
        }))
        .child((!item.settings.is_empty()).then(|| form(s.owner, id, item.settings.clone(), item.values.clone())))
        .into_element()
}

/// The form the manifest's settings schema declares, filled with the saved values. Each change is
/// checked and saved by the host, which hands the values to the plugin.
fn form(owner: Owner, id: String, fields: Vec<SettingField>, values: Map<String, JsonValue>) -> View {
    let error: Signal<Option<String>> = signal(None);
    let rows = fields.into_iter().map(|field| {
        let value = values.get(&field.key).cloned().unwrap_or_else(|| field.default_value());
        let save: Rc<dyn Fn(JsonValue)> = {
            let (id, key) = (id.clone(), field.key.clone());
            Rc::new(move |v: JsonValue| {
                let result = host().ok_or_else(|| vec!["no plugin host".to_owned()]).and_then(|h| h.set_setting(&id, &key, v));
                error.try_set(result.err().map(|e| e.join(" / ")));
            })
        };
        let control = control(owner, &field, value, save);
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .py(px(8.))
            .border_t_1()
            .border_color(c(BORDER))
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(text(field.label.clone()).text_size(px(SMALL)).text_color(c(TEXT)))
                    .child(field.description.clone().map(|d| text(d).text_size(px(CAPTION)).text_color(c(TEXT_3)).into_element())),
            )
            .child(if matches!(field.kind, SettingType::Boolean) {
                view().flex_none().child(control)
            } else if matches!(field.kind, SettingType::Select) {
                view().flex_none().max_w(px(260.)).child(control)
            } else {
                view().flex_none().w(px(260.)).child(control)
            })
    });
    view()
        .gap(px(2.))
        .child(text("設定").text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT_3)))
        .child(rows.collect::<Vec<_>>())
        .child(dynamic(move || error.get().map(|e| text(e).text_size(px(SMALL)).text_color(c(WARN)))))
}

fn control(owner: Owner, field: &SettingField, value: JsonValue, save: Rc<dyn Fn(JsonValue)>) -> AnyElement {
    match field.kind {
        SettingType::Boolean => {
            let on = signal(value.as_bool().unwrap_or(false));
            dynamic(move || {
                let now = on.get();
                let save = save.clone();
                switch(now, move || {
                    on.set(!now);
                    save(JsonValue::Bool(!now));
                })
            })
        }
        SettingType::Select => {
            let current = signal(value.as_str().unwrap_or_default().to_owned());
            let options = field.options.clone();
            let total_chars: usize = options.iter().map(|o| o.label.chars().count()).sum();
            if options.len() <= 3 && total_chars <= 18 {
                dynamic(move || {
                    let on = current.get();
                    segmented(
                        options
                            .iter()
                            .map(|o| {
                                let (v, save) = (o.value.clone(), save.clone());
                                (o.label.clone(), on == o.value, Rc::new(move || {
                                    current.set(v.clone());
                                    save(JsonValue::String(v.clone()));
                                }) as Action)
                            })
                            .collect(),
                    )
                })
            } else {
                dynamic(move || {
                    let on = current.get();
                    let shown = options
                        .iter()
                        .find(|o| o.value == on)
                        .or_else(|| options.first())
                        .map(|o| o.label.clone())
                        .unwrap_or(on);
                    let opts = options.clone();
                    let save = save.clone();
                    view()
                        .flex_row()
                        .h(px(30.))
                        .max_w(px(260.))
                        .overflow_hidden()
                        .px(px(10.))
                        .gap(px(8.))
                        .items_center()
                        .justify_between()
                        .rounded(px(R_MD - 2.))
                        .bg(c(FILL_ACTIVE))
                        .border_1()
                        .border_color(c(BORDER))
                        .hover(|s| s.bg(c(FILL_HOVER)))
                        .cursor(Cursor::Pointer)
                        .on_press(move |e: &PressEvent| {
                            let now = current.get_untracked();
                            let items = opts
                                .iter()
                                .map(|o| {
                                    let (v, save) = (o.value.clone(), save.clone());
                                    nsh_core::element::desktop::MenuItem::new(&o.label)
                                        .checked(now == o.value)
                                        .on_select(move || {
                                            current.try_set(v.clone());
                                            save(JsonValue::String(v.clone()));
                                        })
                                })
                                .collect();
                            owner.run(|| popup_at_press(items, e, 30.));
                        })
                        .child(text(shown).flex_1().min_w_0().max_w(px(218.)).whitespace_nowrap().truncate().text_size(px(SMALL)).text_color(c(TEXT)))
                        .child(icon(Icon::ChevronDown, 13., TEXT_2))
                        .into_element()
                })
            }
        }
        SettingType::Number | SettingType::Integer => {
            let initial = value.as_f64().map(|n| if n.fract() == 0.0 { format!("{}", n as i64) } else { n.to_string() }).unwrap_or_default();
            let integer = field.kind == SettingType::Integer;
            let parse = move |raw: String| {
                let parsed = raw.trim().parse::<f64>().ok().and_then(|n| if integer { (n.fract() == 0.0).then_some(JsonValue::from(n as i64)) } else { serde_json::Number::from_f64(n).map(JsonValue::Number) });
                parsed.unwrap_or(JsonValue::String(raw))
            };
            committed_input(initial, move |raw| save(parse(raw))).0.into_element()
        }
        SettingType::String | SettingType::Secret | SettingType::File | SettingType::Folder => {
            let (input, text_value, committed) = {
                let save = save.clone();
                committed_input(value.as_str().unwrap_or_default().to_owned(), move |raw| save(JsonValue::String(raw)))
            };
            let input = input.masked(field.kind == SettingType::Secret).multiline(field.multiline);
            if !matches!(field.kind, SettingType::File | SettingType::Folder) {
                return input.into_element();
            }
            let (folder, extensions) = (field.kind == SettingType::Folder, field.extensions.clone());
            rows::field_row(
                input,
                vec![button("参照...", Some(Icon::FolderOpen), false, move || {
                    let (extensions, save, committed) = (extensions.clone(), save.clone(), committed.clone());
                    spawn(async move {
                        let mut dialog =
                            if folder { nsh_core::file_dialog::OpenDialog::folders() } else { nsh_core::file_dialog::OpenDialog::files() };
                        if !folder && !extensions.is_empty() {
                            dialog = dialog.filter(nsh_core::file_dialog::FileFilter::new("ファイル", extensions));
                        }
                        if let Ok(Some(paths)) = nsh_core::element::pick_paths(dialog).await
                            && let Some(path) = paths.into_iter().next()
                        {
                            let path = path.display().to_string();
                            if text_value.try_set(path.clone()) {
                                committed.replace(path.clone());
                                save(JsonValue::String(path));
                            }
                        }
                    });
                })
                .into_element()],
            )
            .into_element()
        }
    }
}

/// A text field that hands its text to `commit` on Enter, and when it loses the focus with text
/// other than what it last committed. Returns the field, its text and that last text.
fn committed_input(initial: String, commit: impl Fn(String) + 'static) -> (Input, Signal<String>, Rc<RefCell<String>>) {
    let text_value = signal(initial.clone());
    let committed = Rc::new(RefCell::new(initial));
    let submit = Rc::new({
        let committed = committed.clone();
        move |always: bool| {
            // The field may lose the focus as its card is dropped.
            let Some(raw) = text_value.try_get() else { return };
            if always || *committed.borrow() != raw {
                committed.replace(raw.clone());
                commit(raw);
            }
        }
    });
    let on_enter = submit.clone();
    let input = text_input(text_value, "", move || on_enter(true)).on_blur(move || submit(false));
    (input, text_value, committed)
}

#[cfg(test)]
mod tests {
    use super::reorder_ids;

    #[test]
    fn dragging_a_plugin_row_inserts_it_at_the_drop_slot_without_swapping() {
        let ids = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(reorder_ids(ids(&["a", "b", "c"]), 0, 2), ["b", "c", "a"]);
        assert_eq!(reorder_ids(ids(&["a", "b", "c"]), 2, 0), ["c", "a", "b"]);
        assert_eq!(reorder_ids(ids(&["a", "b", "c"]), 1, 1), ["a", "b", "c"]);
    }
}
