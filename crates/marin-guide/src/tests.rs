use serde_json::json;

use super::*;

const MIN: Millis = 60_000;
/// 2026-12-05 21:00 JST, an arbitrary origin for generated schedules.
const T0: Millis = 1_796_472_000_000;

const NET: u16 = 32736;
const MAIN: u16 = 1024;
const SUB: u16 = 1025;
const OTHER: u16 = 1032;
const DATA: u16 = 1400;

fn service(id: u16, kind: u8) -> Service {
    serde_json::from_value(json!({
        "id": ServiceItemId::new(NetworkId(NET), marin_source::ServiceId(id)).0,
        "serviceId": id, "networkId": NET, "name": format!("svc{id}"), "type": kind,
        "channel": { "type": "GR", "channel": "27" },
    }))
    .unwrap()
}

/// A programme `minutes` long starting `at` minutes after T0. Event ids follow the start minute,
/// so the same slot on two services has the same event id.
fn program(service: u16, at: i64, minutes: i64, name: &str, lv1: u8) -> Program {
    let event = (at + 1000) as u16;
    serde_json::from_value(json!({
        "id": ProgramId::new(NetworkId(NET), marin_source::ServiceId(service), marin_source::EventId(event)).0,
        "eventId": event, "serviceId": service, "networkId": NET,
        "startAt": T0 + at * MIN, "duration": minutes * MIN, "isFree": true,
        "name": name, "genres": [{ "lv1": lv1, "lv2": 0, "un1": 15, "un2": 15 }],
    }))
    .unwrap()
}

fn shared(service: u16, at: i64, minutes: i64, main: u16) -> Program {
    let mut p = program(service, at, minutes, "", 0);
    p.name = None;
    p.genres.clear();
    p.related_items = serde_json::from_value(json!([
        { "type": "shared", "serviceId": main, "eventId": p.event_id }
    ]))
    .unwrap();
    p
}

fn event(kind: &str, p: &Program) -> Event {
    let mut data = json!({
        "id": p.id, "eventId": p.event_id, "serviceId": p.service_id, "networkId": p.network_id,
        "startAt": p.start_at, "duration": p.duration, "isFree": p.is_free, "name": p.name,
    });
    if let Some(g) = p.genres.first() {
        data["genres"] = json!([{ "lv1": g.lv1, "lv2": g.lv2, "un1": g.un1, "un2": g.un2 }]);
    }
    serde_json::from_value(json!({ "resource": "program", "type": kind, "time": 0, "data": data }))
        .unwrap()
}

fn id(service: u16) -> ServiceItemId {
    ServiceItemId::new(NetworkId(NET), marin_source::ServiceId(service))
}

fn name(p: Option<&Program>) -> Option<&str> {
    p.and_then(|p| p.name.as_deref())
}

fn names(ps: &[Program]) -> Vec<&str> {
    ps.iter().filter_map(|p| p.name.as_deref()).collect()
}

/// MAIN: news 0-30, anime 30-60, docs 60-120, anime 120-150. Delivered out of order.
fn guide() -> Guide {
    Guide::new(
        vec![
            service(MAIN, 1),
            service(SUB, 1),
            service(OTHER, 1),
            service(DATA, 0xC0),
        ],
        vec![
            program(MAIN, 60, 60, "港町ドキュメント", 8),
            program(MAIN, 0, 30, "潮騒ニュース", 0),
            program(MAIN, 120, 30, "空色ステーション #12", 7),
            program(MAIN, 30, 30, "灯台守のマリン #7", 7),
            shared(SUB, 0, 30, MAIN),
            shared(SUB, 30, 30, MAIN),
            program(OTHER, 0, 45, "ＮＨＫ　ニュース７", 0),
            program(OTHER, 45, 60, "マリン劇場", 6),
            program(DATA, 0, 60, "data", 0),
        ],
    )
}

#[test]
fn data_services_are_left_out() {
    let g = guide();
    assert_eq!(g.services().len(), 3);
    assert!(g.programs(id(DATA)).is_empty());
    assert_eq!(g.program_count(), 8);
}

#[test]
fn now_next_across_a_programme_boundary() {
    let g = guide();
    let at = |m: i64| g.now_next(id(MAIN), T0 + m * MIN);
    assert_eq!(name(at(29).now), Some("潮騒ニュース"));
    assert_eq!(name(at(29).next), Some("灯台守のマリン #7"));
    // The boundary instant belongs to the programme starting there.
    assert_eq!(name(at(30).now), Some("灯台守のマリン #7"));
    assert_eq!(name(at(30).next), Some("港町ドキュメント"));
    let last = g.now_next(id(MAIN), T0 + 150 * MIN - 1);
    assert_eq!(name(last.now), Some("空色ステーション #12"));
    assert!(last.next.is_none());
}

#[test]
fn now_next_before_the_first_and_after_the_last_programme() {
    let g = guide();
    let before = g.now_next(id(MAIN), T0 - 1);
    assert!(before.now.is_none());
    assert_eq!(name(before.next), Some("潮騒ニュース"));
    let after = g.now_next(id(MAIN), T0 + 150 * MIN);
    assert!(after.now.is_none() && after.next.is_none());
    assert!(g.now_next(id(DATA), T0).now.is_none());
}

#[test]
fn now_next_in_a_gap_has_no_now() {
    let mut g = guide();
    let news = g.programs(id(MAIN))[0].clone();
    g.apply([&event("remove", &news)]);
    let gap = g.now_next(id(MAIN), T0 + 10 * MIN);
    assert!(gap.now.is_none());
    assert_eq!(name(gap.next), Some("灯台守のマリン #7"));
}

#[test]
fn window_holds_programmes_overlapping_it() {
    let g = guide();
    let w = |a: i64, b: i64| names(g.window(id(MAIN), T0 + a * MIN, T0 + b * MIN));
    assert_eq!(w(10, 20), ["潮騒ニュース"]);
    // Ends are exclusive: a programme ending at t0 or starting at t1 is outside.
    assert_eq!(w(30, 60), ["灯台守のマリン #7"]);
    assert_eq!(
        w(29, 61),
        ["潮騒ニュース", "灯台守のマリン #7", "港町ドキュメント"]
    );
    assert_eq!(w(-60, 0), Vec::<&str>::new());
    assert_eq!(w(150, 200), Vec::<&str>::new());
    assert_eq!(w(-1000, 1000).len(), 4);
}

#[test]
fn window_over_a_large_generated_schedule_matches_a_linear_scan() {
    // 60 services, 8 days of programmes of 5 to 120 minutes: the size of a real Mirakurun.
    let mut programs = Vec::new();
    let mut services = Vec::new();
    for s in 0..60u16 {
        services.push(service(2000 + s, 1));
        let mut at = 0;
        let mut i = 0i64;
        while at < 8 * 24 * 60 {
            let minutes = 5 + (i * 37 + i64::from(s) * 11) % 116;
            programs.push(program(2000 + s, at, minutes, "x", (i % 16) as u8));
            at += minutes;
            i += 1;
        }
    }
    let total = programs.len();
    let g = Guide::new(services, programs.clone());
    assert_eq!(g.program_count(), total);
    for (t0, t1) in [(0, 180), (1234, 1300), (8 * 24 * 60 - 30, 9 * 24 * 60)] {
        let (t0, t1) = (T0 + t0 * MIN, T0 + t1 * MIN);
        for s in 0..60u16 {
            let want: Vec<ProgramId> = programs
                .iter()
                .filter(|p| p.service_id.0 == 2000 + s && p.start_at < t1 && t0 < p.end_at())
                .map(|p| p.id)
                .collect();
            let got: Vec<ProgramId> = g
                .window(id(2000 + s), t0, t1)
                .iter()
                .map(|p| p.id)
                .collect();
            assert_eq!(got, want);
        }
    }
}

#[test]
fn shared_events_read_as_their_main_programme() {
    let g = guide();
    let sub = g.now_next(id(SUB), T0 + 35 * MIN);
    assert_eq!(name(sub.now), Some("灯台守のマリン #7"));
    assert!(sub.now.unwrap().is_anime());
    assert_eq!(name(sub.next), None, "SUB has nothing after 60");
}

#[test]
fn main_programme_that_lists_its_subchannel_and_itself_stays_the_source() {
    // A real main channel's event lists every sharing service, itself included.
    let mut main = program(MAIN, 0, 30, "気象情報", 0);
    main.related_items = serde_json::from_value(json!([
        { "type": "shared", "serviceId": MAIN, "eventId": main.event_id },
        { "type": "shared", "serviceId": SUB, "eventId": main.event_id },
    ]))
    .unwrap();
    let g = Guide::new(
        vec![service(MAIN, 1), service(SUB, 1)],
        vec![main, shared(SUB, 0, 30, MAIN)],
    );
    assert_eq!(name(g.now_next(id(MAIN), T0).now), Some("気象情報"));
    assert_eq!(name(g.now_next(id(SUB), T0).now), Some("気象情報"));
}

#[test]
fn created_programme_replaces_those_it_overlaps() {
    let mut g = guide();
    let special = program(MAIN, 20, 60, "臨時ニュース", 0);
    assert!(g.apply([&event("create", &special)]));
    let all = names(g.programs(id(MAIN)));
    assert_eq!(all, ["臨時ニュース", "空色ステーション #12"]);
}

#[test]
fn updated_programme_moves_and_renames_in_place() {
    let mut g = guide();
    let mut docs = g.programs(id(MAIN))[2].clone();
    docs.start_at += 10 * MIN;
    docs.duration -= 10 * MIN;
    docs.name = Some("港町ドキュメント（拡大版）".into());
    g.apply([&event("update", &docs)]);
    assert_eq!(name(g.now_next(id(MAIN), T0 + 65 * MIN).now), None);
    assert_eq!(
        name(g.now_next(id(MAIN), T0 + 75 * MIN).now),
        Some("港町ドキュメント（拡大版）")
    );
    assert_eq!(g.programs(id(MAIN)).len(), 4);
}

#[test]
fn removed_programme_goes_and_unknown_removal_changes_nothing() {
    let mut g = guide();
    let anime = g.programs(id(MAIN))[1].clone();
    assert!(g.apply([&event("remove", &anime)]));
    assert_eq!(g.programs(id(MAIN)).len(), 3);
    assert!(!g.apply([&event("remove", &anime)]));
    let elsewhere = program(9999, 0, 30, "unknown service", 0);
    assert!(!g.apply([&event("create", &elsewhere)]));
}

#[test]
fn applying_events_twice_is_the_same_as_once() {
    let events = [
        event("create", &program(MAIN, 150, 30, "深夜アニメ", 7)),
        event("update", &program(MAIN, 0, 30, "潮騒ニュース（字）", 0)),
        event("remove", &program(MAIN, 60, 60, "", 0)),
    ];
    let mut once = guide();
    once.apply(&events);
    let mut twice = guide();
    twice.apply(&events);
    twice.apply(&events);
    assert_eq!(once.programs(id(MAIN)), twice.programs(id(MAIN)));
    assert_eq!(
        names(once.programs(id(MAIN))),
        [
            "潮騒ニュース（字）",
            "灯台守のマリン #7",
            "空色ステーション #12",
            "深夜アニメ"
        ]
    );
}

#[test]
fn renamed_main_programme_reaches_its_shared_copy() {
    let mut g = guide();
    g.apply([&event(
        "update",
        &program(MAIN, 30, 30, "灯台守のマリン #8", 7),
    )]);
    assert_eq!(
        name(g.now_next(id(SUB), T0 + 35 * MIN).now),
        Some("灯台守のマリン #8")
    );
}

#[test]
fn search_steps_through_matches_by_start_then_service_and_wraps() {
    let g = guide();
    let find = |text, after| {
        g.search(
            Filter {
                text,
                anime_only: false,
            },
            T0,
            after,
        )
        .map(|p| (p.service_id.0, p.start_at))
    };
    let first = find("マリン", None).unwrap();
    // SUB's shared copy of the anime matches too, after MAIN at the same start.
    assert_eq!(first, (MAIN, T0 + 30 * MIN));
    let order: Vec<_> = std::iter::successors(
        g.search(
            Filter {
                text: "マリン",
                anime_only: false,
            },
            T0,
            None,
        ),
        |p| {
            g.search(
                Filter {
                    text: "マリン",
                    anime_only: false,
                },
                T0,
                Some(p.id),
            )
        },
    )
    .take(4)
    .map(|p| (p.service_id.0, (p.start_at - T0) / MIN))
    .collect();
    assert_eq!(order, [(MAIN, 30), (SUB, 30), (OTHER, 45), (MAIN, 30)]);
    assert_eq!(find("存在しない", None), None);
}

#[test]
fn search_ignores_case_and_width_and_skips_ended_programmes() {
    let g = guide();
    let found = g.search(
        Filter {
            text: "nhk ニュース",
            anime_only: false,
        },
        T0,
        None,
    );
    assert_eq!(name(found), Some("ＮＨＫ　ニュース７"));
    assert!(
        g.search(
            Filter {
                text: "nhk",
                anime_only: false
            },
            T0 + 45 * MIN,
            None
        )
        .is_none()
    );
}

#[test]
fn anime_filter_finds_only_anime() {
    let g = guide();
    let anime = Filter {
        text: "",
        anime_only: true,
    };
    let all: Vec<_> = std::iter::successors(g.search(anime, T0, None), |p| {
        g.search(anime, T0, Some(p.id))
    })
    .take(4)
    .map(|p| (p.service_id.0, (p.start_at - T0) / MIN))
    .collect();
    assert_eq!(all, [(MAIN, 30), (SUB, 30), (MAIN, 120), (MAIN, 30)]);
    assert!(
        g.search(
            Filter {
                text: "ニュース",
                anime_only: true
            },
            T0,
            None
        )
        .is_none()
    );
}
