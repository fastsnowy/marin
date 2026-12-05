//! Adding plugins from the settings window's プラグイン page: from a GitHub URL or a picked /
//! dropped `.zip` archive, with a review of what each plugin may do before anything is installed.
//! Fetching and installing run off the UI thread.

use std::path::PathBuf;

use gpui::{App, Context, Entity, FontWeight, PathPromptOptions, SharedString, div, prelude::*, px};
use marin_plugin_host::PluginId;
use marin_plugin_host::install::{Staged, StagedPlugin};

use crate::icons::Icon;
use crate::plugins::{self, Plugins};
use crate::prefs;
use crate::search::SearchField;
use crate::settings::{Category, SettingsWindow};
use crate::theme::{self, BODY, BORDER, CAPTION, FILL, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, WARN};

pub struct InstallPanel {
    url_field: Entity<SearchField>,
    state: State,
}

enum State {
    Idle,
    Busy(&'static str),
    Review { staged: Staged, selected: Vec<PluginId> },
    Note(String, bool),
}

enum Source {
    Path(PathBuf),
    Url(String),
}

impl InstallPanel {
    pub fn new(cx: &mut App) -> Self {
        let url_field = cx.new(|cx| SearchField::with_initial(String::new(), "https://github.com/owner/repo または owner/repo", cx));
        Self { url_field, state: State::Idle }
    }
}

impl SettingsWindow {
    fn set_install_state(&mut self, state: State) {
        self.install.state = state;
    }

    /// Opens the plugins folder in Finder / Explorer, creating it first.
    pub fn open_plugins_folder(&mut self, cx: &mut Context<Self>) {
        let dir = cx.global::<Plugins>().dir().clone();
        if dir.as_os_str().is_empty() {
            self.set_install_state(State::Note("プラグインフォルダの場所がわかりません".into(), true));
            return;
        }
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.set_install_state(State::Note(format!("{}: {e}", dir.display()), true));
            return;
        }
        cx.open_with_system(&dir);
    }

    fn pick_plugin_source(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("追加するプラグイン (.zip) を選択".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| this.start_install(Source::Path(path), cx));
        })
        .detach();
    }

    fn install_from_url(&mut self, cx: &mut Context<Self>) {
        let url = self.install.url_field.read(cx).query().trim().to_owned();
        if url.is_empty() {
            self.set_install_state(State::Note("URL を入力してください".into(), true));
            return;
        }
        self.start_install(Source::Url(url), cx);
    }

    /// A file or folder dropped on a window: show the プラグイン page and review it there.
    pub fn install_dropped(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let Some(path) = paths.first().cloned() else { return };
        self.show(Category::Plugins, cx);
        self.start_install(Source::Path(path), cx);
    }

    fn start_install(&mut self, source: Source, cx: &mut Context<Self>) {
        let panel = &mut self.install;
        if matches!(panel.state, State::Busy(_)) {
            return;
        }
        let Some(installer) = plugins::installer() else {
            panel.state = State::Note("プラグインフォルダの場所がわかりません".into(), true);
            return;
        };
        panel.state = State::Busy(match source {
            Source::Url(_) => "ダウンロードしています...",
            Source::Path(_) => "読み込んでいます...",
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let staged = cx
                .background_executor()
                .spawn(async move {
                    match source {
                        Source::Path(p) => installer.stage_path(&p),
                        Source::Url(u) => installer.stage_url(&u),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let state = match staged {
                    Ok(staged) => {
                        let selected = staged.plugins.iter().map(|p| p.manifest.id.clone()).collect();
                        State::Review { staged, selected }
                    }
                    Err(e) => State::Note(e.to_string(), true),
                };
                this.set_install_state(state);
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_install_pick(&mut self, id: &PluginId) {
        let State::Review { selected, .. } = &mut self.install.state else { return };
        match selected.iter().position(|s| s == id) {
            Some(i) => {
                selected.remove(i);
            }
            None => selected.push(id.clone()),
        }
    }

    fn commit_install(&mut self, cx: &mut Context<Self>) {
        let panel = &mut self.install;
        let State::Review { selected, .. } = &panel.state else { return };
        if selected.is_empty() {
            return;
        }
        let State::Review { staged, selected } = std::mem::replace(&mut panel.state, State::Busy("インストールしています...")) else {
            unreachable!("checked above")
        };
        let Some(installer) = plugins::installer() else {
            panel.state = State::Note("プラグインフォルダの場所がわかりません".into(), true);
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { installer.commit(staged, &selected) }).await;
            let _ = this.update(cx, |this, cx| {
                let state = match result {
                    Ok(ids) => {
                        plugins::reload(cx);
                        State::Note(format!("{} 件のプラグインをインストールしました。下の一覧のスイッチで有効にできます。", ids.len()), false)
                    }
                    Err(e) => State::Note(format!("インストールできませんでした: {e}"), true),
                };
                this.set_install_state(state);
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_install(&mut self) {
        self.set_install_state(State::Idle);
    }

    pub fn uninstall_plugin(&mut self, id: PluginId, name: String, cx: &mut Context<Self>) {
        if matches!(self.install.state, State::Busy(_)) {
            return;
        }
        let Some(installer) = plugins::installer() else {
            self.set_install_state(State::Note("プラグインフォルダの場所がわかりません".into(), true));
            return;
        };
        self.set_install_state(State::Busy("アンインストールしています..."));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let id_bg = id.clone();
            let result = cx
                .background_executor()
                .spawn(async move { installer.uninstall(&id_bg, true) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let state = match result {
                    Ok(true) => {
                        prefs::edit(cx, |s| {
                            plugins::remove_plugin_steps(&mut s.pipeline, &id);
                            s.plugin_keys.retain(|step, _| step.plugin != id);
                        });
                        plugins::reload(cx);
                        State::Note(format!("「{name}」をアンインストールしました。"), false)
                    }
                    Ok(false) => State::Note(format!("「{name}」はすでに削除されています。"), false),
                    Err(e) => State::Note(format!("アンインストールできませんでした: {e}"), true),
                };
                this.set_install_state(state);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn render_install_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let panel = &self.install;
        let busy = matches!(panel.state, State::Busy(_));
        let url_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .child(div().flex_1().min_w_0().child(panel.url_field.clone()))
            .child(theme::icon_button("plugin-url-paste", Icon::Paste, 30.).on_click(cx.listener(|this, _, _, cx| {
                this.install.url_field.update(cx, |field, cx| field.paste(cx));
            })))
            .child(
                theme::button("plugin-url-install", "GitHub から追加", Some(Icon::Download), true)
                    .when(busy, |d| d.opacity(0.5))
                    .on_click(cx.listener(|this, _, _, cx| this.install_from_url(cx))),
            );

        let file_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .child(
                theme::button("plugin-file-install", ".zip から追加...", Some(Icon::FilePlus), false)
                    .when(busy, |d| d.opacity(0.5))
                    .on_click(cx.listener(|this, _, _, cx| this.pick_plugin_source(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(CAPTION))
                    .text_color(theme::c(TEXT_3))
                    .child(".zip ファイルを選択、またはウィンドウへドラッグ＆ドロップ。ローカル開発時は上の「フォルダを開く」から直接配置できます。"),
            );

        let status = match &panel.state {
            State::Idle => None,
            State::Busy(msg) => Some(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(SMALL))
                    .text_color(theme::c(TEXT_2))
                    .child(theme::icon(Icon::Download, 13., TEXT_2))
                    .child(*msg),
            ),
            State::Note(msg, is_err) => Some(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(6.))
                    .text_size(px(SMALL))
                    .text_color(theme::c(if *is_err { WARN } else { theme::ACCENT }))
                    .child(theme::icon(if *is_err { Icon::Alert } else { Icon::Check }, 13., if *is_err { WARN } else { theme::ACCENT }))
                    .child(div().flex_1().min_w_0().child(SharedString::from(msg.clone()))),
            ),
            State::Review { staged, selected } => Some(self.render_review(staged, selected, cx)),
        };

        div()
            .p(px(12.))
            .rounded(px(R_MD))
            .bg(theme::c(FILL))
            .border_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).child("プラグインを追加"))
                    .child(
                        div()
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT_3))
                            .child("GitHub のリンク（リポジトリ・tree・blob・Releases）またはローカルの .zip"),
                    ),
            )
            .child(url_row)
            .child(file_row)
            .children(status)
    }

    fn render_review(&self, staged: &Staged, selected: &[PluginId], cx: &mut Context<Self>) -> gpui::Div {
        let rows: Vec<_> = staged
            .plugins
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let on = selected.contains(&p.manifest.id);
                let id = p.manifest.id.clone();
                review_row(i, p, on).child(
                    theme::switch(("plugin-install-pick", i), on).on_click(cx.listener(move |this, _, _, _| this.toggle_install_pick(&id))),
                )
            })
            .collect();
        let problems: Vec<_> = staged
            .problems
            .iter()
            .map(|msg| {
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(6.))
                    .text_size(px(CAPTION))
                    .text_color(theme::c(WARN))
                    .child(theme::icon(Icon::Alert, 12., WARN))
                    .child(div().flex_1().min_w_0().child(SharedString::from(format!("追加できません: {msg}"))))
            })
            .collect();
        let count = selected.len();
        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).truncate().child(SharedString::from(format!("取得元: {}", staged.source))))
            .children(rows)
            .children(problems)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(theme::button("plugin-install-cancel", "キャンセル", None, false).on_click(cx.listener(|this, _, _, _| this.cancel_install())))
                    .when(!staged.plugins.is_empty(), |d| {
                        d.child(
                            theme::button("plugin-install-commit", format!("インストール ({count})"), Some(Icon::Check), true)
                                .when(count == 0, |d| d.opacity(0.5))
                                .on_click(cx.listener(|this, _, _, cx| this.commit_install(cx))),
                        )
                    }),
            )
    }
}

/// One plugin found in the staging folder: what it is, whether it updates an installed one,
/// and every permission it asks for, hosts spelled out.
fn review_row(i: usize, p: &StagedPlugin, on: bool) -> gpui::Stateful<gpui::Div> {
    let m = &p.manifest;
    let status = match &p.replaces {
        None => "新規".to_owned(),
        Some(old) => match &old.version {
            Some(v) if *v == m.version => "再インストール".to_owned(),
            Some(v) => format!("更新 v{v} → v{}", m.version),
            None => "置き換え".to_owned(),
        },
    };
    let mut perms: Vec<String> = Vec::new();
    if !m.permissions.hosts.is_empty() {
        let hosts: Vec<String> = m.permissions.hosts.iter().map(|h| h.to_string()).collect();
        perms.push(format!("通信: {}", hosts.join(", ")));
    }
    if m.permissions.storage {
        perms.push("ストレージ".into());
    }
    if m.permissions.capture {
        perms.push("キャプチャ画像".into());
    }
    if m.permissions.program {
        perms.push("番組情報".into());
    }
    let perms = if perms.is_empty() { "権限なし".to_owned() } else { format!("権限: {}", perms.join(" / ")) };
    div()
        .id(("plugin-install-row", i))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .when(!on, |d| d.opacity(0.6))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(div().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(theme::c(TEXT)).child(SharedString::from(m.name.clone())))
                        .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(format!("v{}", m.version)))
                        .child(
                            div()
                                .px(px(7.))
                                .py(px(1.))
                                .rounded_full()
                                .bg(theme::c(theme::ACCENT_SOFT))
                                .text_size(px(CAPTION))
                                .text_color(theme::c(theme::ACCENT))
                                .child(status),
                        )
                        .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_2)).child(plugins::world_label(m.world))),
                )
                .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(SharedString::from(m.id.to_string())))
                .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_2)).child(perms)),
        )
}
