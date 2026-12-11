//! `--kit`: every control of the kit in one window, to look at them and to check that text typed
//! through an input method (Japanese IME) is committed into the text input.

use std::rc::Rc;

use nsh_core::prelude::*;
use nsh_engine::{HostChannel, Root};

use crate::icons::Icon;
use crate::kit::{Action, button, choice_row, drawer, icon_button, popup_menu, section_label, segmented, slider, switch, text_input};
use crate::theme::{BODY, CONTENT_BG, TEXT, TEXT_2, c};
use crate::windows::{AppView, Screen, WindowSpec};

pub struct KitScreen;

impl Screen for KitScreen {
    fn spec(&self) -> WindowSpec {
        WindowSpec { kind: "kit", title: "marin kit".into(), size: (900., 560.), min_size: (600., 400.), keeps_app: true, hidden_title: false, standard_title_bar: false, own_caption: false }
    }

    fn load(&self, view: &AppView, _: &HostChannel) {
        view.load(Root::of::<Kit>().into());
    }
}

#[component]
fn Kit() -> impl IntoElement {
    let typed = signal(String::new());
    let committed = signal(String::new());
    let level = signal(0.4f32);
    let drawer_open = signal(false);
    let menu_open = signal(false);
    let on = signal(true);
    let picked = signal(0usize);
    effect(move || {
        let t = typed.get();
        if !t.is_empty() {
            println!("kit: text {t:?}");
        }
    });
    let items: Vec<(&'static str, Action)> = vec![
        ("コピー", Rc::new(|| println!("kit: menu コピー"))),
        ("保存", Rc::new(|| println!("kit: menu 保存"))),
    ];
    crate::theme::with_ui_font(view())
        .size_full()
        .bg(c(CONTENT_BG))
        .p(px(24.))
        .pt(px(crate::windows::TITLE_BAR + 16.))
        .gap(px(14.))
        .child(section_label("ボタン"))
        .child(
            view()
                .flex_row()
                .gap(px(8.))
                .items_center()
                .child(button("保存", Some(Icon::Check), true, || println!("kit: button")))
                .child(button("ドロワー", None, false, move || drawer_open.update(|o| *o = !*o)))
                .child(button("メニュー", None, false, move || menu_open.set(true)))
                .child(icon_button(32., || Icon::Pin, move || on.get(), move || on.update(|o| *o = !*o)))
                .child(dynamic(move || switch(on.get(), move || on.update(|o| *o = !*o)))),
        )
        .child(section_label("スライダー"))
        .child(
            view()
                .flex_row()
                .gap(px(12.))
                .items_center()
                .child(slider(move || level.get(), move |f| level.set(f), move || println!("kit: slider {:.2}", level.get_untracked())).w(px(240.)))
                .child(text(move || format!("{:.0}%", level.get() * 100.)).text_size(px(BODY)).text_color(c(TEXT))),
        )
        .child(section_label("選択"))
        .child(dynamic(move || {
            let p = picked.get();
            segmented(
                ["地デジ", "BS", "CS"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, l)| {
                        let action: Action = Rc::new(move || picked.set(i));
                        (l.to_owned(), p == i, action)
                    })
                    .collect(),
            )
            .w(px(300.))
        }))
        .child(view().w(px(300.)).child(dynamic(move || choice_row("日本語".into(), picked.get() == 0, move || picked.set(0)))))
        .child(section_label("テキスト入力"))
        .child(text_input(typed, "ここに入力", move || committed.set(typed.get_untracked())).w(px(360.)))
        .child(text(move || format!("入力中: {}", typed.get())).text_size(px(BODY)).text_color(c(TEXT_2)))
        .child(text(move || format!("確定: {}", committed.get())).text_size(px(BODY)).text_color(c(TEXT)))
        .child(drawer(
            "ドロワー",
            300.,
            move || drawer_open.get(),
            move || drawer_open.set(false),
            |_| {},
            || text("ドロワーの中身").text_size(px(BODY)).text_color(c(TEXT)).into_element(),
        ))
        .child(popup_menu(menu_open, (220., 80.), items))
}
