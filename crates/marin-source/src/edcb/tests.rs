//! Tuner handling and answer parsing against scripted servers, with short times. `tests/edcb.rs`
//! runs the public client against the fake EDCB.

use std::pin::Pin;
use std::sync::Mutex;
use std::task::Poll;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;
use crate::{ChannelType, Error, Genre, NetworkId, RelatedKind};

const FIRST: ServiceItemId = ServiceItemId(3_273_601_024);
const SECOND: ServiceItemId = ServiceItemId(3_273_701_032);
const LAUNCH: Duration = Duration::from_millis(20);
const LINGER: Duration = Duration::from_millis(150);
const QUICK: Timing = Timing {
    connect: Duration::from_secs(2),
    metadata: Duration::from_secs(2),
    programs: Duration::from_secs(5),
    set_channel: Duration::from_secs(5),
    relay: Duration::from_millis(500),
    relay_retry: Duration::from_millis(5),
    linger: LINGER,
    close_retry: Duration::from_millis(5),
    release: Duration::from_millis(500),
};

const LIST: &str = "マリンテレビ\tマリン\t32736\t32736\t1024\t1\t0\t1\t1\r\n\
    うみねこ放送\tうみねこ\t32737\t32737\t1032\t1\t0\t1\t1\t3\r\n";

fn response(code: i32, body: &[u8]) -> Option<Vec<u8>> {
    let len = body.len() as i32;
    Some([&code.to_le_bytes(), &len.to_le_bytes(), body].concat())
}

/// What a server in order answers.
fn healthy(command: i32) -> Option<Vec<u8>> {
    match command {
        wire::FILE_COPY => response(1, LIST.as_bytes()),
        wire::NWTV_ID_SET_CH => response(1, &5i32.to_le_bytes()),
        wire::RELAY_VIEW_STREAM | wire::NWTV_ID_CLOSE => response(1, &[]),
        _ => response(0, &[]),
    }
}

/// Commands with their bodies, in the order they arrived.
type Requests = Vec<(i32, Vec<u8>)>;

struct Scripted {
    url: EdcbUrl,
    requests: Arc<Mutex<Requests>>,
}

/// Answers requests one after the other, as EpgTimerSrv does, also when the client has gone.
/// `None` never answers.
async fn scripted(answer: impl Fn(i32) -> Option<Vec<u8>> + Send + 'static) -> Scripted {
    scripted_with(LAUNCH, answer).await
}

/// [`scripted`], taking `launch` for each SET_CH.
async fn scripted_with(
    launch: Duration,
    answer: impl Fn(i32) -> Option<Vec<u8>> + Send + 'static,
) -> Scripted {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("tcp://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((mut socket, _)) = listener.accept().await {
            let Ok(command) = socket.read_i32_le().await else {
                continue;
            };
            let mut body = vec![0; socket.read_i32_le().await.unwrap() as usize];
            socket.read_exact(&mut body).await.unwrap();
            if command == wire::NWTV_ID_SET_CH {
                tokio::time::sleep(launch).await;
            }
            log.lock().unwrap().push((command, body));
            let answer = answer(command);
            if let Some(bytes) = &answer {
                let _ = socket.write_all(bytes).await;
            }
            if answer.is_none() || command == wire::RELAY_VIEW_STREAM {
                held.push(socket);
            }
        }
    });
    Scripted {
        url: EdcbUrl::parse(&url).unwrap(),
        requests,
    }
}

impl Scripted {
    fn client(&self, tuner_id: i32) -> EdcbClient {
        EdcbClient::with_timing(self.url.clone(), tuner_id, QUICK)
    }

    fn count(&self, command: i32) -> usize {
        let requests = self.requests.lock().unwrap();
        requests.iter().filter(|(c, _)| *c == command).count()
    }

    /// Whether SET_CH came for the tuner after the last CLOSE.
    fn is_open(&self, tuner_id: i32) -> bool {
        let id = tuner_id.to_le_bytes();
        let requests = self.requests.lock().unwrap();
        let last = requests.iter().rev().find(|(command, body)| {
            (*command == wire::NWTV_ID_SET_CH && body[18..22] == id)
                || (*command == wire::NWTV_ID_CLOSE && *body == id)
        });
        last.is_some_and(|(command, _)| *command == wire::NWTV_ID_SET_CH)
    }

    fn tuner_commands(&self) -> Vec<i32> {
        let requests = self.requests.lock().unwrap();
        let commands = requests.iter().map(|&(command, _)| command);
        commands
            .filter(|c| [wire::NWTV_ID_SET_CH, wire::NWTV_ID_CLOSE].contains(c))
            .collect()
    }

    async fn until_count(&self, command: i32, count: usize) {
        for _ in 0..500 {
            if self.count(command) >= count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("command {command} did not come {count} times");
    }

    async fn until_closed(&self, tuner_id: i32) {
        for _ in 0..500 {
            if !self.is_open(tuner_id) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("tuner {tuner_id} stays open");
    }
}

fn reason<T>(result: Result<T>) -> String {
    match result {
        Err(Error::Edcb { reason, .. }) => reason,
        Err(other) => panic!("unexpected error {other}"),
        Ok(_) => panic!("unexpected success"),
    }
}

#[tokio::test]
async fn a_dropped_stream_closes_the_tuner_after_the_linger() {
    let server = scripted(healthy).await;
    let stream = server.client(1).stream(FIRST).await.unwrap();
    // The player drops streams on threads that are not in the runtime.
    std::thread::spawn(move || drop(stream)).join().unwrap();
    assert!(server.is_open(1));
    server.until_closed(1).await;
}

#[tokio::test]
async fn a_stream_started_within_the_linger_keeps_the_tuner() {
    let server = scripted(healthy).await;
    let client = server.client(1);
    drop(client.stream(FIRST).await.unwrap());
    let _stream = client.stream(SECOND).await.unwrap();
    tokio::time::sleep(LINGER * 3).await;
    assert_eq!(server.count(wire::NWTV_ID_SET_CH), 2);
    assert_eq!(server.count(wire::NWTV_ID_CLOSE), 0);
}

#[tokio::test]
async fn a_released_stream_does_not_close_the_tuner_of_the_next_client() {
    let server = scripted(healthy).await;
    let old = server.client(1);
    let stream = old.stream(FIRST).await.unwrap();
    old.release().await;
    assert!(!server.is_open(1));
    let _next = server.client(1).stream(SECOND).await.unwrap();
    drop(stream);
    tokio::time::sleep(LINGER * 3).await;
    assert!(server.is_open(1));
}

#[tokio::test]
async fn release_cancels_streams_that_are_starting() {
    let server = scripted(healthy).await;
    let client = server.client(1);
    let start = |service| {
        let client = client.clone();
        tokio::spawn(async move { client.stream(service).await })
    };
    let tuning = start(FIRST);
    let waiting = start(SECOND);
    tokio::time::sleep(LAUNCH / 2).await;
    client.release().await;
    assert!(tuning.await.unwrap().is_err());
    assert!(waiting.await.unwrap().is_err());
    tokio::time::sleep(LINGER * 3).await;
    assert!(!server.is_open(1));

    let first = client.stream(FIRST).await.unwrap();
    let tuned = server.count(wire::NWTV_ID_SET_CH);
    let waiting = start(SECOND);
    tokio::time::sleep(LAUNCH).await;
    client.release().await;
    drop(first);
    assert!(waiting.await.unwrap().is_err());
    assert_eq!(server.count(wire::NWTV_ID_SET_CH), tuned);
}

/// Drops the future when it is pending for the `polls`th time. Returns whether it finished.
async fn abandon_after<F: Future>(polls: usize, future: F) -> bool {
    let mut future: Pin<Box<F>> = Box::pin(future);
    let mut pending = 0;
    std::future::poll_fn(|cx| match future.as_mut().poll(cx) {
        Poll::Ready(_) => Poll::Ready(true),
        Poll::Pending => {
            pending += 1;
            if pending == polls {
                Poll::Ready(false)
            } else {
                Poll::Pending
            }
        }
    })
    .await
}

#[tokio::test]
async fn abandoning_stream_at_any_point_leaves_no_tuner_open() {
    let abandon = |polls| async move {
        let relays = Mutex::new(0);
        let server = scripted(move |command| {
            let mut relays = relays.lock().unwrap();
            *relays += usize::from(command == wire::RELAY_VIEW_STREAM);
            match command {
                wire::RELAY_VIEW_STREAM if *relays <= 2 => response(0, &[]),
                _ => healthy(command),
            }
        })
        .await;
        let finished = abandon_after(polls, server.client(1).stream(FIRST)).await;
        // Longer than the launch, which goes on without the client, and the linger.
        tokio::time::sleep((LAUNCH + LINGER) * 2).await;
        server.until_closed(1).await;
        (finished, server.count(wire::NWTV_ID_SET_CH) > 0)
    };
    let cases: Vec<_> = (1..=60).map(|polls| tokio::spawn(abandon(polls))).collect();
    let mut outcomes = Vec::new();
    for case in cases {
        outcomes.push(case.await.unwrap());
    }
    let abandoned_after_tuning = (false, true);
    assert!(outcomes.contains(&abandoned_after_tuning), "{outcomes:?}");
    assert!(outcomes.contains(&(true, true)), "{outcomes:?}");
}

#[tokio::test]
async fn a_relay_that_never_starts_points_to_srv_pipe_and_closes_the_tuner() {
    let server = scripted(|command| match command {
        wire::RELAY_VIEW_STREAM => response(0, &[]),
        _ => healthy(command),
    })
    .await;
    let text = reason(server.client(1).stream(FIRST).await);
    assert!(text.contains("SrvPipe"), "{text}");
    assert!(server.count(wire::RELAY_VIEW_STREAM) > 1);
    server.until_closed(1).await;
}

#[tokio::test]
async fn switching_quickly_does_not_queue_up_channels_on_the_server() {
    let server = scripted_with(Duration::from_millis(200), healthy).await;
    let client = server.client(1);
    client.services().await.unwrap();
    for i in 0..10 {
        let service = [FIRST, SECOND][i % 2];
        let abandoned = tokio::time::timeout(Duration::from_millis(10), client.stream(service));
        assert!(abandoned.await.is_err());
    }
    let _stream = client.stream(FIRST).await.unwrap();
    let tuned = server.count(wire::NWTV_ID_SET_CH);
    assert!(tuned <= 3, "{tuned} channels were tuned");
}

#[tokio::test]
async fn release_is_quick_while_the_server_is_still_tuning() {
    let mut timing = QUICK;
    timing.release = Duration::from_millis(150);
    let launch = timing.release * 3;
    let server = scripted_with(launch, healthy).await;
    let client = EdcbClient::with_timing(server.url.clone(), 1, timing);
    client.services().await.unwrap();
    let abandoned = tokio::time::timeout(Duration::from_millis(50), client.stream(FIRST));
    assert!(abandoned.await.is_err());
    let started = std::time::Instant::now();
    client.release().await;
    assert!(started.elapsed() < launch, "{:?}", started.elapsed());
    // Its CLOSE is queued before anything the next client with this id sends.
    let _next = server.client(1).stream(SECOND).await.unwrap();
    tokio::time::sleep(LINGER * 2).await;
    let commands = server.tuner_commands();
    let (tune, close) = (wire::NWTV_ID_SET_CH, wire::NWTV_ID_CLOSE);
    assert_eq!(commands, [tune, close, tune]);
}

/// A server whose first `failures` CLOSE requests get no answer.
async fn failing_close(failures: usize) -> Scripted {
    let closes = Mutex::new(0);
    scripted(move |command| {
        let mut closes = closes.lock().unwrap();
        *closes += usize::from(command == wire::NWTV_ID_CLOSE);
        match command {
            wire::NWTV_ID_CLOSE if *closes <= failures => Some(Vec::new()),
            _ => healthy(command),
        }
    })
    .await
}

#[tokio::test]
async fn an_unused_tuner_is_closed_however_often_it_fails() {
    let server = failing_close(5).await;
    drop(server.client(1).stream(FIRST).await.unwrap());
    server.until_count(wire::NWTV_ID_CLOSE, 6).await;
    tokio::time::sleep(LINGER).await;
    assert_eq!(server.count(wire::NWTV_ID_CLOSE), 6, "closed is closed");
}

#[tokio::test]
async fn a_new_stream_does_not_wait_for_the_next_try_to_close() {
    let server = failing_close(usize::MAX).await;
    let mut timing = QUICK;
    timing.close_retry = LINGER * 3;
    let client = EdcbClient::with_timing(server.url.clone(), 1, timing);
    drop(client.stream(FIRST).await.unwrap());
    server.until_count(wire::NWTV_ID_CLOSE, 1).await;
    let started = std::time::Instant::now();
    let _stream = client.stream(SECOND).await.unwrap();
    assert!(started.elapsed() < timing.close_retry);
    tokio::time::sleep(timing.close_retry * 2).await;
    assert_eq!(server.count(wire::NWTV_ID_CLOSE), 1, "the tuner is in use");
}

#[tokio::test]
async fn release_tries_to_close_a_few_times_only() {
    let server = failing_close(1).await;
    let client = server.client(1);
    client.release().await;
    client.release().await;
    assert_eq!(server.count(wire::NWTV_ID_CLOSE), 2);

    let server = failing_close(usize::MAX).await;
    let client = server.client(1);
    let stream = client.stream(FIRST).await.unwrap();
    client.release().await;
    let tries = server.count(wire::NWTV_ID_CLOSE);
    assert!((1..=3).contains(&tries), "{tries}");
    // By now the id may belong to another client.
    drop(stream);
    tokio::time::sleep(LINGER * 2).await;
    assert_eq!(server.count(wire::NWTV_ID_CLOSE), tries);
}

#[tokio::test]
async fn release_gives_up_waiting_for_a_server_that_hangs() {
    let server = scripted(|command| match command {
        wire::NWTV_ID_CLOSE => None,
        _ => healthy(command),
    })
    .await;
    let client = server.client(1);
    drop(client.stream(FIRST).await.unwrap());
    let started = std::time::Instant::now();
    client.release().await;
    assert!(
        started.elapsed() < QUICK.release * 3,
        "{:?}",
        started.elapsed()
    );
    assert!(!server.is_open(1), "the request got through");
}

#[tokio::test]
async fn an_unreachable_or_refusing_server_says_what_to_check() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("tcp://{}", listener.local_addr().unwrap());
    drop(listener);
    let gone = EdcbClient::with_timing(EdcbUrl::parse(&url).unwrap(), 1, QUICK);
    let text = reason(gone.services().await);
    assert!(text.contains("ネットワーク接続を許可する"), "{text}");

    let denied = scripted(|_| Some(Vec::new())).await;
    let text = reason(denied.client(1).services().await);
    assert!(text.contains("アクセス制御"), "{text}");

    let loading = scripted(|command| match command {
        wire::ENUM_PG_INFO_EX => response(208, &[]),
        _ => healthy(command),
    })
    .await;
    let text = reason(loading.client(1).programs().await);
    assert!(text.contains("208"), "{text}");
}

#[tokio::test]
async fn malformed_answers_are_errors() {
    let header = |size: i32| Some([1i32.to_le_bytes(), size.to_le_bytes()].concat());
    let huge_count = [12i32, i32::MAX, 0].map(i32::to_le_bytes).concat();
    for answer in [
        header(i32::MAX),
        header(-1),
        header(1000),
        header(0),
        Some(vec![1, 0, 0]),
        response(1, &huge_count),
        response(1, &[0xff; 64]),
    ] {
        let shown = format!("{answer:?}");
        let server = scripted(move |command| match command {
            wire::FILE_COPY => healthy(command),
            _ => answer.clone(),
        })
        .await;
        let client = server.client(1);
        assert!(client.programs().await.is_err(), "{shown}");
        // Remote control keys are optional, so a bad answer only leaves them out.
        let services = client.services().await.unwrap();
        let keys: Vec<_> = services.iter().map(|s| s.remote_control_key_id).collect();
        assert_eq!(keys, [None, Some(3)], "{shown}");
    }
    let empty = scripted(|_| response(1, b"; comment\r\n")).await;
    let text = reason(empty.client(1).services().await);
    assert!(text.contains("チャンネルスキャン"), "{text}");
}

fn structure(fields: &[Vec<u8>]) -> Vec<u8> {
    wire::structure(&fields.concat())
}

fn vector(items: &[Vec<u8>]) -> Vec<u8> {
    let count = (items.len() as i32).to_le_bytes().to_vec();
    structure(&[count, items.concat()])
}

fn u16s(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn service_info(ids: [u16; 3], remote_control_key: u8) -> Vec<u8> {
    let strings = ["", "マリンテレビ", "マリン", ""]
        .map(wire::string)
        .concat();
    // The last field stands for one that a newer server appends.
    let fields = [
        u16s(&ids),
        vec![1, 0],
        strings,
        vec![remote_control_key],
        vec![9; 5],
    ];
    structure(&fields)
}

#[tokio::test]
async fn missing_remote_control_keys_come_from_the_programme_data() {
    let server = scripted(|command| match command {
        wire::ENUM_SERVICE => {
            let services = [
                service_info([32736, 32736, 1024], 1),
                service_info([32737, 32737, 1032], 9),
            ];
            response(1, &vector(&services))
        }
        _ => healthy(command),
    })
    .await;
    let services = server.client(1).services().await.unwrap();
    let keys: Vec<_> = services.iter().map(|s| s.remote_control_key_id).collect();
    assert_eq!(keys, [Some(1), Some(3)], "the channel list's own key wins");
}

#[test]
fn channel_lists_parse_in_every_encoding() {
    let text = "マリンテレビ\tマリン\t32736\t32736\t1024\t1\t0\t1\t1\r\n\
        ; comment\r\n\
        broken\tx\tnot a number\t1\t1\t1\t0\t1\t1\r\n\
        BSマリン\tBS\t4\t16400\t151\t1\t0\t1\t1\t5\r\n\
        重複\tBS\t4\t16401\t151\t1\t0\t1\t1\t6\r\n\
        ワンセグ\tCATV\t65000\t2\t3\t192\t1\t0\t0\t0\textra\r\n";
    let utf16: Vec<u8> = format!("\u{feff}{text}")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let cp932 = encoding_rs::SHIFT_JIS.encode(text).0.into_owned();
    for (encoding, file) in [
        ("UTF-8", text.as_bytes().to_vec()),
        ("UTF-8 with BOM", format!("\u{feff}{text}").into_bytes()),
        ("UTF-16LE", utf16),
        ("CP932", cp932),
    ] {
        let services: Vec<Service> = convert::channel_list(&file)
            .into_iter()
            .map(Service::from)
            .collect();
        let names: Vec<&str> = services.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            ["マリンテレビ", "BSマリン", "ワンセグ"],
            "{encoding}"
        );
        assert_eq!(services[0].id, FIRST);
        assert_eq!(services[0].remote_control_key_id, None);
        let channel = services[1].channel.as_ref().unwrap();
        assert_eq!(channel.kind, ChannelType::BS);
        assert_eq!(channel.channel, "16400");
        assert_eq!(services[1].remote_control_key_id, Some(5));
        assert_eq!(services[2].service_type, 0xC0);
        assert_eq!(services[2].channel, None);
    }
}

/// 2026-12-27 19:00:00 in Japan.
const START: i64 = 1_798_365_600_000;

struct EventBytes {
    id: u16,
    has_start: bool,
    has_duration: bool,
    /// Short text, extended text, genres, video, audio, event group, relay.
    optional: [Option<Vec<Vec<u8>>>; 7],
    pay: u8,
}

impl EventBytes {
    fn new(id: u16) -> Self {
        Self {
            id,
            has_start: true,
            has_duration: true,
            optional: Default::default(),
            pay: 0,
        }
    }

    fn encode(self) -> Vec<u8> {
        let optional = self
            .optional
            .map(|fields| structure(&fields.unwrap_or_default()))
            .concat();
        structure(&[
            u16s(&[32736, 32736, 1024, self.id]),
            vec![u8::from(self.has_start)],
            u16s(&[2026, 12, 0, 27, 19, 0, 0, 0]),
            vec![u8::from(self.has_duration)],
            1800i32.to_le_bytes().to_vec(),
            optional,
            vec![self.pay],
            // Fields that a newer server appends.
            vec![7; 3],
        ])
    }
}

fn guide(ids: [u16; 3], events: Vec<EventBytes>) -> Vec<u8> {
    let events: Vec<_> = events.into_iter().map(EventBytes::encode).collect();
    structure(&[service_info(ids, 1), vector(&events), vec![7; 3]])
}

fn full_event() -> EventBytes {
    let group = |kind: u8, ids: &[[u16; 4]]| {
        let items: Vec<_> = ids
            .iter()
            .map(|ids| structure(&[u16s(ids), vec![7]]))
            .collect();
        Some(vec![vec![kind], vector(&items)])
    };
    let genre = structure(&[vec![7, 1, 15, 14]]);
    let audio = |tag: u8, main: u8, rate: u8| {
        structure(&[vec![2, 3, tag, 15, 255, 0, main, 1, rate], wire::string("")])
    };
    let extended = "- 番組内容\r\n一行目\r\n二行目\r\n- \r\nつづき\r\n- 出演者\r\nマリン";
    EventBytes {
        optional: [
            Some(vec![wire::string("灯台守"), wire::string("霧の夜\r\nに")]),
            Some(vec![wire::string(extended)]),
            Some(vec![vector(&[genre])]),
            Some(vec![vec![1, 0xB3, 0], wire::string("")]),
            Some(vec![vector(&[audio(16, 1, 7), audio(17, 0, 5)])]),
            group(1, &[[32736, 32736, 1024, 1], [32736, 32736, 1025, 1]]),
            group(4, &[[32737, 32737, 1032, 9]]),
        ],
        pay: 1,
        ..EventBytes::new(1)
    }
}

fn first_only(key: ServiceKey) -> bool {
    key.id() == FIRST
}

#[test]
fn programmes_convert_to_mirakuruns_conventions() {
    let body = vector(&[
        guide([32736, 32736, 1024], vec![full_event()]),
        guide([32736, 32736, 1408], vec![EventBytes::new(2)]),
    ]);
    let programs = convert::programs(&body, first_only).unwrap();
    let [p] = programs.as_slice() else {
        panic!("{programs:?}");
    };
    assert_eq!((p.service_item_id(), p.event_id.0), (FIRST, 1));
    assert_eq!(
        (p.start_at, p.duration, p.is_free),
        (START, 1_800_000, false)
    );
    assert_eq!(p.name.as_deref(), Some("灯台守"));
    assert_eq!(p.description.as_deref(), Some("霧の夜\nに"));
    let extended = p.extended.as_ref().unwrap();
    assert_eq!(extended["番組内容"], "一行目\n二行目\nつづき");
    assert_eq!(extended["出演者"], "マリン");
    assert_eq!(
        p.genres,
        [Genre {
            lv1: 7,
            lv2: 1,
            un1: 15,
            un2: 14
        }]
    );
    let video = p.video.as_ref().unwrap();
    assert_eq!(video.kind.as_deref(), Some("mpeg2"));
    assert_eq!(video.resolution.as_deref(), Some("1080i"));
    let audios: Vec<_> = p
        .audios
        .iter()
        .map(|a| (a.component_tag, a.is_main, a.sampling_rate))
        .collect();
    assert_eq!(audios, [(16, true, 48_000), (17, false, 32_000)]);
    let related: Vec<_> = p
        .related_items
        .iter()
        .map(|r| (r.kind, r.network_id, r.service_id.0))
        .collect();
    assert_eq!(
        related,
        [
            (RelatedKind::Shared, None, 1024),
            (RelatedKind::Shared, None, 1025),
            (RelatedKind::Relay, Some(NetworkId(32737)), 1032),
        ]
    );
    assert_eq!(p.shared_with(), None);
}

#[test]
fn incomplete_events_keep_what_they_have() {
    let shared = structure(&[u16s(&[32736, 32736, 1025, 5])]);
    let mut subchannel = EventBytes::new(3);
    subchannel.optional[5] = Some(vec![vec![1], vector(&[shared])]);
    let body = vector(&[guide(
        [32736, 32736, 1024],
        vec![
            EventBytes {
                has_start: false,
                ..EventBytes::new(1)
            },
            EventBytes {
                has_duration: false,
                ..EventBytes::new(2)
            },
            subchannel,
        ],
    )]);
    let programs = convert::programs(&body, first_only).unwrap();
    let ids: Vec<_> = programs.iter().map(|p| p.event_id.0).collect();
    assert_eq!(ids, [2, 3], "an event without a start time has no place");
    assert_eq!(programs[0].duration, 300_000);
    assert_eq!((&programs[0].name, &programs[0].extended), (&None, &None));
    let main = programs[1].shared_with().unwrap().parts();
    assert_eq!((main.1.0, main.2.0), (1025, 5));
}

#[test]
fn damaged_programme_data_never_panics() {
    let body = vector(&[guide(
        [32736, 32736, 1024],
        vec![full_event(), EventBytes::new(2)],
    )]);
    for len in 0..body.len() {
        assert!(
            convert::programs(&body[..len], first_only).is_err(),
            "cut to {len}"
        );
    }
    for at in 0..body.len() - 4 {
        for value in [i32::MAX, i32::MIN, -1, 0, 3, 5] {
            let mut damaged = body.clone();
            damaged[at..at + 4].copy_from_slice(&value.to_le_bytes());
            let _ = convert::programs(&damaged, first_only);
            let _ = convert::remote_control_keys(&damaged);
        }
    }
}
