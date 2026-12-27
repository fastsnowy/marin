//! The player on a fake EDCB: which tuners it leaves open. EDCB never closes one by itself.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use fake_mirakurun::edcb::{Edcb, Options};
use fake_mirakurun::{Config, TsSource, ts};
use marin_player_core::player::{Command, CoreEvent, Live, PlayerCore};
use marin_player_core::state::Settings;
use marin_player_core::tokio_runtime;

/// Keeps the tests away from the state of the marin installed on this machine.
static SCRATCH: LazyLock<PathBuf> = LazyLock::new(|| {
    let dir = std::env::temp_dir().join(format!("marin-edcb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test starts here, before marin's threads read the environment.
    unsafe { std::env::set_var("MARIN_STATE_DIR", &dir) };
    dir
});

fn serve(launch: Duration) -> (Edcb, String) {
    serve_with(|options| options.launch = launch)
}

fn serve_with(change: impl FnOnce(&mut Options)) -> (Edcb, String) {
    LazyLock::force(&SCRATCH);
    let config = Config::default_config();
    let source = TsSource::with_bitrate(ts::synthetic(4e6, 2.0), 4e6).unwrap();
    let mut options = Options::new(&config);
    change(&mut options);
    let edcb = Edcb::new(config, source, options);
    let listener = tokio_runtime().block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("tcp://{}", listener.local_addr().unwrap());
    tokio_runtime().spawn(edcb.clone().serve(listener));
    (edcb, url)
}

fn player(url: &str) -> PlayerCore<()> {
    let settings = Settings { buffer_dir: Some(SCRATCH.clone()), muted: true, ..Settings::default() };
    let live = Live::connect(url, None, Instant::now()).unwrap();
    PlayerCore::new(Arc::new(|_| ()), settings, Some(Box::new(live)), Instant::now())
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn quitting_closes_the_tuner() {
    let (edcb, url) = serve(Duration::ZERO);
    let mut core = player(&url);
    assert!(edcb.open_tuners().is_empty(), "connecting opens no tuner");
    core.command(Command::Tune);
    wait_until("the tuner to open", || !edcb.open_tuners().is_empty());
    drop(core);
    assert_eq!(edcb.open_tuners(), []);
}

#[test]
fn quitting_while_the_tuner_starts_leaves_none_open() {
    let (edcb, url) = serve(Duration::from_millis(400));
    let mut core = player(&url);
    core.command(Command::Tune);
    std::thread::sleep(Duration::from_millis(150));
    drop(core);
    assert_eq!(edcb.commands().len(), 2, "tuned, then closed: {:?}", edcb.commands());
    assert_eq!(edcb.open_tuners(), []);
}

#[test]
fn quitting_while_the_guide_loads_stops_the_load() {
    let transfer = Duration::from_millis(100);
    let (edcb, url) = serve_with(|options| {
        options.guide_transfer = transfer;
        options.exit = transfer;
    });
    let mut core = player(&url);
    core.command(Command::Tune);
    wait_until("the tuner to open", || !edcb.open_tuners().is_empty());
    drop(core);
    assert_eq!(edcb.open_tuners(), []);
    let answered = edcb.guide_answers();
    assert!(answered < Config::default_config().services.len(), "the guide was still loading");
    std::thread::sleep(transfer * 2);
    assert_eq!(edcb.guide_answers(), answered);
}

#[test]
fn quitting_closes_a_tuner_that_a_crash_left_open() {
    let (edcb, url) = serve(Duration::ZERO);
    drop(player(&url));
    assert_eq!(edcb.commands().len(), 1, "one CLOSE: {:?}", edcb.commands());
}

#[test]
fn moving_to_another_server_closes_the_tuner_on_the_old_one() {
    let ((old, old_url), (new, new_url)) = (serve(Duration::ZERO), serve(Duration::ZERO));
    let mut core = player(&old_url);
    core.command(Command::Tune);
    wait_until("the tuner to open", || !old.open_tuners().is_empty());
    core.command(Command::Reconnect(new_url));
    wait_until("the new connection", || core.tick(Instant::now()).iter().any(|e| matches!(e, CoreEvent::Connected)));
    assert_eq!(old.open_tuners(), []);
    wait_until("the tuner on the new server", || !new.open_tuners().is_empty());
}

#[test]
fn a_server_that_does_not_answer_leaves_the_old_one_usable() {
    let (edcb, url) = serve(Duration::ZERO);
    let mut core = player(&url);
    core.command(Command::Reconnect("tcp://127.0.0.1:1".into()));
    wait_until("the connection to fail", || {
        core.tick(Instant::now());
        !core.is_busy_tuning()
    });
    core.command(Command::Tune);
    wait_until("the tuner to open", || !edcb.open_tuners().is_empty());
}

#[test]
fn nothing_is_tuned_on_the_old_server_while_moving_to_another() {
    let (edcb, url) = serve(Duration::ZERO);
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut core = player(&url);
    core.command(Command::Reconnect(format!("tcp://{}", silent.local_addr().unwrap())));
    core.command(Command::Tune);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(edcb.commands().len(), 0, "{:?}", edcb.commands());
}
