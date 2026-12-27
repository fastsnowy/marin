//! The public EDCB client against the fake EDCB.

use std::time::Duration;

use bytes::Bytes;
use fake_mirakurun::edcb::{Command, Edcb, Options};
use fake_mirakurun::{Config, TsSource};
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use marin_source::edcb::{EdcbClient, EdcbUrl};
use marin_source::{BaseUrl, Client, Program, Service, ServiceItemId};

const FIRST: ServiceItemId = ServiceItemId(3_273_601_024);
const SECOND: ServiceItemId = ServiceItemId(3_273_701_032);

async fn bind() -> (tokio::net::TcpListener, std::net::SocketAddr) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

async fn spawn_both() -> (Client, EdcbClient) {
    // Both serve the default config.
    let ts = TsSource::from_pcr(fake_mirakurun::ts::synthetic(15e6, 1.0)).unwrap();
    let (listener, address) = bind().await;
    let router = fake_mirakurun::router(Config::default_config(), ts);
    tokio::spawn(fake_mirakurun::serve(listener, router));
    let mirakurun = Client::new(BaseUrl::parse(&format!("http://{address}")).unwrap());
    let (_, url) = spawn_edcb(|_| {}).await;
    (mirakurun, EdcbClient::new(url, 1))
}

/// EDCB has no logos, language codes or physical channel numbers to give.
fn without_mirakuruns_extras(services: &mut [Service], programs: &mut [Program]) {
    for service in services {
        service.logo_id = None;
        service.has_logo_data = false;
        if let Some(channel) = &mut service.channel {
            channel.channel.clear();
        }
    }
    for audio in programs.iter_mut().flat_map(|p| &mut p.audios) {
        audio.langs.clear();
    }
}

#[tokio::test]
async fn both_servers_give_the_same_channels_and_guide() {
    let (mirakurun, edcb) = spawn_both().await;
    let mut expected = (
        mirakurun.services().await.unwrap(),
        mirakurun.programs().await.unwrap(),
    );
    let mut got = (
        edcb.services().await.unwrap(),
        edcb.programs().await.unwrap(),
    );
    without_mirakuruns_extras(&mut expected.0, &mut expected.1);
    without_mirakuruns_extras(&mut got.0, &mut got.1);
    assert_eq!(got.0, expected.0);
    assert!(!got.1.is_empty());
    assert_eq!(got.1, expected.1);
}

#[tokio::test]
async fn programmes_load_without_asking_for_the_services_first() {
    let (_, edcb) = spawn_both().await;
    assert!(!edcb.programs().await.unwrap().is_empty());
}

async fn spawn_edcb(change: impl FnOnce(&mut Options)) -> (Edcb, EdcbUrl) {
    let ts = TsSource::from_pcr(fake_mirakurun::ts::synthetic(15e6, 1.0)).unwrap();
    let config = Config::default_config();
    let mut options = Options::new(&config);
    change(&mut options);
    let server = Edcb::new(config, ts, options);
    let (listener, address) = bind().await;
    tokio::spawn(server.clone().serve(listener));
    let url = EdcbUrl::parse(&format!("tcp://{address}")).unwrap();
    (server, url)
}

async fn assert_streams_ts(stream: &mut BoxStream<'static, marin_source::Result<Bytes>>) {
    let mut received = Vec::new();
    while received.len() < 4 * 188 {
        received.extend_from_slice(&stream.next().await.expect("the stream goes on").unwrap());
    }
    let packets = received.as_chunks::<188>().0;
    assert!(packets.iter().all(|packet| packet[0] == 0x47));
}

#[tokio::test]
async fn stream_delivers_ts_once_the_relay_is_ready() {
    let (server, url) = spawn_edcb(|options| options.relay_refusals = 3).await;
    let client = EdcbClient::new(url, 7);
    let mut stream = client.stream(FIRST).await.unwrap();
    assert_streams_ts(&mut stream).await;
    let open = server.open_tuners();
    assert_eq!(open.len(), 1);
    assert_eq!((open[0].id, open[0].service), (7, FIRST.0));
}

#[tokio::test]
async fn no_free_tuner_and_an_unlisted_service_are_told_apart() {
    let (server, url) = spawn_edcb(|options| options.view_tuners = 0).await;
    let client = EdcbClient::new(url, 1);
    let error = client.stream(ServiceItemId(1)).await.err().unwrap();
    assert!(error.to_string().contains("チャンネルリスト"), "{error}");
    assert_eq!(server.commands(), []);
    let error = client.stream(FIRST).await.err().unwrap();
    let text = error.to_string();
    assert!(text.contains("視聴に使用するBonDriver"), "{text}");
}

#[tokio::test]
async fn switching_services_waits_for_the_old_stream_and_retunes_the_same_tuner() {
    let (server, url) = spawn_edcb(|_| {}).await;
    let client = EdcbClient::new(url, 1);
    let first = client.stream(FIRST).await.unwrap();
    let process = server.open_tuners()[0].process;
    let next = tokio::spawn({
        let client = client.clone();
        async move { client.stream(SECOND).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!next.is_finished());
    assert_eq!(server.commands().len(), 1);
    drop(first);
    assert_streams_ts(&mut next.await.unwrap().unwrap()).await;
    let open = server.open_tuners();
    assert_eq!((open[0].process, open[0].service), (process, SECOND.0));
    let tuned = |service: ServiceItemId| Command::SetChannel {
        id: 1,
        service: service.0,
    };
    assert_eq!(server.commands(), [tuned(FIRST), tuned(SECOND)]);
}

#[tokio::test]
async fn release_closes_the_tuner_at_once_and_ends_the_stream() {
    let (server, url) = spawn_edcb(|_| {}).await;
    let client = EdcbClient::new(url, 1);
    client.release().await;
    let close = Command::Close { id: 1 };
    assert_eq!(server.commands(), [close], "for one left by a crash");
    client.release().await;
    assert_eq!(server.commands(), [close], "it is known to be closed");

    let mut stream = client.stream(FIRST).await.unwrap();
    client.release().await;
    assert_eq!(server.open_tuners(), []);
    let end = async { while let Some(Ok(_)) = stream.next().await {} };
    tokio::time::timeout(Duration::from_secs(5), end)
        .await
        .expect("the relay ends with the tuner");

    drop(stream);
    drop(client.stream(SECOND).await.unwrap());
    client.release().await;
    assert_eq!(server.open_tuners(), [], "release does not linger");
}

#[tokio::test]
async fn clients_with_different_ids_do_not_disturb_each_other() {
    let (server, url) = spawn_edcb(|_| {}).await;
    let a = EdcbClient::new(url.clone(), 1);
    let b = EdcbClient::new(url, 2);
    let first = a.stream(FIRST).await.unwrap();
    let mut second = b.stream(SECOND).await.unwrap();
    assert_eq!(server.open_tuners().len(), 2);
    drop(first);
    a.release().await;
    let open = server.open_tuners();
    assert_eq!(open.len(), 1);
    assert_eq!((open[0].id, open[0].service), (2, SECOND.0));
    assert_streams_ts(&mut second).await;
}

#[tokio::test]
async fn a_guide_that_takes_long_to_send_does_not_hold_up_tuning() {
    let (_, url) = spawn_edcb(|options| {
        options.guide_transfer = Duration::from_millis(150);
        options.relay_refusals = 1;
    })
    .await;
    let client = EdcbClient::new(url, 1);
    client.services().await.unwrap();
    let guide = tokio::spawn({
        let client = client.clone();
        async move { client.programs().await }
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    let mut stream = client.stream(FIRST).await.unwrap();
    assert_streams_ts(&mut stream).await;
    assert!(!guide.is_finished(), "tuning waited for the whole guide");
    assert!(!guide.await.unwrap().unwrap().is_empty());
}

#[tokio::test]
async fn a_service_without_programmes_leaves_the_rest_of_the_guide() {
    let (_, url) = spawn_edcb(|options| options.without_guide = vec![FIRST.0]).await;
    let client = EdcbClient::new(url, 1);
    let programs = client.programs().await.unwrap();
    let has = |service| programs.iter().any(|p| p.service_item_id() == service);
    assert!(!has(FIRST));
    assert!(has(SECOND));
}
