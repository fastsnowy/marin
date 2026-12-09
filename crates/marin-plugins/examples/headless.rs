//! Runs a built plugin's `main` without a window: emits player events, runs its commands and asks
//! its enricher, printing what it does. `cargo run -p marin-plugins --example headless -- <dir>`

use std::time::Duration;

use marin_plugins::api::{Program, Tune};
use marin_plugins::{Event, PlayerState, Plugin};

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let dir = std::env::args().nth(1).expect("usage: headless <built plugin dir>");
    let plugin = Plugin::open(dir.as_ref()).expect("plugin");
    let _engine = plugin.start_headless().expect("engine");
    std::thread::sleep(Duration::from_millis(300));

    plugin.set_player(PlayerState { service: "TOKYO MX1".into(), title: "テスト番組".into(), ..Default::default() });
    plugin.emit(Event::Tune(Tune { service: "TOKYO MX1".into(), ..Default::default() }));
    for command in plugin.commands() {
        println!("command: {command:?}");
        let _ = plugin.run_command(&command.id);
    }
    std::thread::sleep(Duration::from_millis(300));
    for out in plugin.take_outgoing() {
        println!("hook: {out:?}");
    }

    let program = Program {
        name: "【新】ぼっち・ざ・ろっく！ #1「転がるぼっち」".into(),
        service: "TOKYO MX1".into(),
        broadcast_time: Some("2022-10-08T23:30:00+09:00".into()),
        ..Default::default()
    };
    let started = std::time::Instant::now();
    match plugin.enrich(&program, Duration::from_secs(15)) {
        Ok(v) => println!("enrich ({:?}): {v:?}", started.elapsed()),
        Err(e) => println!("enrich failed: {e}"),
    }
    for e in plugin.errors() {
        println!("error: {e}");
    }
}
