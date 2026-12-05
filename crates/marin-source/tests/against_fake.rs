use std::time::{Duration, Instant};

use futures_util::StreamExt;
use marin_source::{BaseUrl, ChannelType, Client, Error, EventData, EventType, ServiceItemId};

const BITRATE: f64 = 15_000_000.0;

async fn spawn_fake() -> Client {
    let ts =
        fake_mirakurun::TsSource::from_pcr(fake_mirakurun::ts::synthetic(BITRATE, 4.0)).unwrap();
    let mut config = fake_mirakurun::Config::default_config();
    config.event_interval_ms = 100;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(fake_mirakurun::serve(
        listener,
        fake_mirakurun::router(config, ts),
    ));
    Client::new(BaseUrl::parse(&format!("http://{addr}")).unwrap())
}

#[tokio::test]
async fn services_parse_with_channels_and_consistent_ids() {
    let services = spawn_fake().await.services().await.unwrap();
    assert_eq!(services.len(), 6);
    for s in &services {
        assert_eq!(
            s.id.0,
            u64::from(s.network_id.0) * 100_000 + u64::from(s.service_id.0)
        );
    }
    let types: Vec<_> = services
        .iter()
        .filter_map(|s| s.channel.as_ref().map(|c| c.kind))
        .collect();
    assert!(
        [ChannelType::GR, ChannelType::BS, ChannelType::CS]
            .iter()
            .all(|t| types.contains(t))
    );
}

#[tokio::test]
async fn services_with_logo_data_serve_a_png_logo() {
    let client = spawn_fake().await;
    let service = client.services().await.unwrap().remove(0);
    assert!(service.has_logo_data);
    let png = client.logo(service.id).await.unwrap();
    assert_eq!(&png[1..4], b"PNG");
    assert!(matches!(
        client.logo(marin_source::ServiceItemId(1)).await,
        Err(marin_source::Error::Status { .. })
    ));
}

#[tokio::test]
async fn programs_of_every_service_come_in_one_request() {
    let client = spawn_fake().await;
    let services = client.services().await.unwrap();
    let programs = client.programs().await.unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    for s in &services {
        assert!(
            programs
                .iter()
                .any(|p| p.service_item_id() == s.id && p.start_at <= now && now < p.end_at()),
            "nothing on air on {}",
            s.name
        );
    }
    assert!(programs.iter().any(|p| p.is_anime()), "no lv1=0x7 program");
    let shared: Vec<_> = programs.iter().filter_map(|p| p.shared_with()).collect();
    assert!(!shared.is_empty(), "no shared event");
    assert!(
        shared.iter().all(|id| programs.iter().any(|p| p.id == *id)),
        "a shared event points at no program"
    );
}

#[tokio::test]
async fn tuners_parse() {
    let tuners = spawn_fake().await.tuners().await.unwrap();
    assert_eq!(tuners.len(), 3);
    assert_eq!(tuners[0].types, vec![ChannelType::GR]);
    assert!(
        tuners
            .iter()
            .all(|t| t.is_available && t.is_free && t.users.is_empty())
    );
}

#[tokio::test]
async fn stream_is_aligned_ts_at_real_time_rate() {
    const WANT: usize = 3 * 1024 * 1024;
    let client = spawn_fake().await;
    let service = client.services().await.unwrap().remove(0);
    let started = Instant::now();
    let mut stream = client.stream(service.id, 0).await.unwrap();
    let mut data = Vec::with_capacity(WANT);
    tokio::time::timeout(Duration::from_secs(5), async {
        while data.len() < WANT {
            data.extend_from_slice(&stream.next().await.unwrap().unwrap());
        }
    })
    .await
    .expect("3 MB within 5 s");
    let elapsed = started.elapsed().as_secs_f64();

    let whole = data.len() / 188 * 188;
    assert!(
        data[..whole]
            .as_chunks::<188>()
            .0
            .iter()
            .all(|p| p[0] == 0x47),
        "lost 188-byte sync"
    );
    let measured = data.len() as f64 * 8.0 / elapsed;
    println!(
        "stream: {:.2} MB in {elapsed:.2} s = {:.2} MB/s ({:.2} Mbit/s), source {:.2} Mbit/s",
        data.len() as f64 / 1e6,
        data.len() as f64 / 1e6 / elapsed,
        measured / 1e6,
        BITRATE / 1e6
    );
    assert!(
        (measured / BITRATE - 1.0).abs() < 0.15,
        "rate {measured} vs {BITRATE}"
    );
}

#[tokio::test]
async fn events_stream_yields_typed_tuner_updates() {
    let mut events = spawn_fake().await.events().await.unwrap();
    for _ in 0..2 {
        let event = tokio::time::timeout(Duration::from_secs(3), events.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(event.kind, EventType::Update);
        assert!(matches!(event.data, EventData::Tuner(_)));
    }
}

#[tokio::test]
async fn unknown_service_is_a_status_error() {
    let err = spawn_fake()
        .await
        .stream(ServiceItemId(1), 0)
        .await
        .err()
        .unwrap();
    assert!(
        matches!(err, Error::Status { status, .. } if status == 404),
        "{err}"
    );
}

#[tokio::test]
async fn closed_port_is_a_connect_error() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let client = Client::new(BaseUrl::parse(&format!("http://127.0.0.1:{port}")).unwrap());
    assert!(matches!(
        client.services().await,
        Err(Error::Connect { .. })
    ));
}
