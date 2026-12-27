//! A fake EDCB EpgTimerSrv: the same services, schedule and TS as the fake Mirakurun, over
//! CtrlCmd TCP. Like the real one it answers commands one at a time, keeps a tuner open until told
//! to close it, and acts on a request whose client has already gone.

mod retarget;
mod wire;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedMutexGuard, watch};

use crate::{Config, ServiceConfig, TsSource, now_ms, schedule_around};
use retarget::Retarget;

const RELAY_VIEW_STREAM: i32 = 301;
const ENUM_SERVICE: i32 = 1021;
const ENUM_PG_INFO_EX: i32 = 1029;
const FILE_COPY: i32 = 1060;
const NWTV_ID_SET_CH: i32 = 1073;
const NWTV_ID_CLOSE: i32 = 1074;

const SUCCESS: i32 = 1;
const ERROR: i32 = 0;
const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// How the server behaves, for tests of what goes wrong.
#[derive(Debug, Clone)]
pub struct Options {
    /// Tuners that can view at once. 0 acts like a server without 「視聴に使用するBonDriver」.
    pub view_tuners: usize,
    /// Whether EpgDataCap_Bon sends to 「SrvPipe」. Without it every relay is refused.
    pub srv_pipe: bool,
    /// Relay requests refused after each launch and retune.
    pub relay_refusals: u32,
    /// How long SET_CH takes to start or retune a tuner.
    pub launch: Duration,
    /// How long CLOSE takes to stop a tuner.
    pub exit: Duration,
    /// How long sending one service's programmes takes. Like every answer but the relay's, it
    /// keeps the other commands waiting.
    pub guide_transfer: Duration,
    /// ServiceItemIds of services without programmes.
    pub without_guide: Vec<u64>,
    /// Print tuners opening and closing to stderr.
    pub log: bool,
}

impl Options {
    pub fn new(config: &Config) -> Self {
        Self {
            view_tuners: config.tuners.len(),
            srv_pipe: true,
            relay_refusals: 2,
            launch: Duration::ZERO,
            exit: Duration::ZERO,
            guide_transfer: Duration::ZERO,
            without_guide: Vec::new(),
            log: false,
        }
    }
}

/// A running EpgDataCap_Bon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenTuner {
    /// The id the client chose.
    pub id: i32,
    pub process: i32,
    /// ServiceItemId of the tuned service.
    pub service: u64,
}

/// A command that concerned a tuner, in the order the server took them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    SetChannel { id: i32, service: u64 },
    Close { id: i32 },
}

#[derive(Clone)]
pub struct Edcb(Arc<Shared>);

struct Shared {
    config: Config,
    ts: TsSource,
    options: Options,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    tuners: HashMap<i32, Tuner>,
    launched: i32,
    commands: Vec<Command>,
    guide_answers: usize,
}

struct Tuner {
    process: i32,
    refusals: u32,
    /// Dropping it ends the relay, as the process exits.
    service: watch::Sender<(u64, u16)>,
    /// The pipe takes one reader.
    pipe: Arc<tokio::sync::Mutex<()>>,
}

type Feed = (watch::Receiver<(u64, u16)>, OwnedMutexGuard<()>);

impl Edcb {
    pub fn new(config: Config, ts: TsSource, options: Options) -> Self {
        Self(Arc::new(Shared {
            config,
            ts,
            options,
            state: Mutex::default(),
        }))
    }

    pub fn open_tuners(&self) -> Vec<OpenTuner> {
        let mut open: Vec<OpenTuner> = self
            .state()
            .tuners
            .iter()
            .map(|(&id, tuner)| OpenTuner {
                id,
                process: tuner.process,
                service: tuner.service.borrow().0,
            })
            .collect();
        open.sort_by_key(|tuner| tuner.id);
        open
    }

    pub fn commands(&self) -> Vec<Command> {
        self.state().commands.clone()
    }

    /// Finished `ENUM_PG_INFO_EX` requests.
    pub fn guide_answers(&self) -> usize {
        self.state().guide_answers
    }

    pub async fn serve(self, listener: TcpListener) -> std::io::Result<()> {
        loop {
            let (mut socket, _) = listener.accept().await?;
            let reading = tokio::time::timeout(Duration::from_secs(5), read_request(&mut socket));
            let Ok(Ok((command, body))) = reading.await else {
                continue;
            };
            if command == RELAY_VIEW_STREAM {
                match self.feed(&body) {
                    Some(feed) => {
                        let ts = self.0.ts.clone();
                        tokio::spawn(relay(socket, ts, feed));
                    }
                    None => {
                        let _ = socket.write_all(&wire::response(ERROR, &[])).await;
                    }
                }
                continue;
            }
            let response = match self.answer(command, &body).await {
                Some(body) => wire::response(SUCCESS, &body),
                None => wire::response(ERROR, &[]),
            };
            let _ = socket.write_all(&response).await;
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn answer(&self, command: i32, body: &[u8]) -> Option<Vec<u8>> {
        let config = &self.0.config;
        match command {
            FILE_COPY => (body == wire::string("ChSet5.txt")).then(|| channel_list(config)),
            ENUM_SERVICE => {
                let services = config.services.iter().map(|s| service_info(config, s));
                Some(wire::vector(&services.collect::<Vec<_>>()))
            }
            ENUM_PG_INFO_EX => self.guide(body).await,
            NWTV_ID_SET_CH => self.set_channel(body).await,
            NWTV_ID_CLOSE => self.close(i32_at(body, 0)?).await,
            _ => None,
        }
    }

    /// Takes `[mask, key]` pairs and a time range, as EnumEventInfoProc in EDCB's EpgDBManager.
    async fn guide(&self, body: &[u8]) -> Option<Vec<u8>> {
        let (config, options) = (&self.0.config, &self.0.options);
        let values: Vec<i64> = body
            .get(8..)?
            .as_chunks()
            .0
            .iter()
            .map(|&v| i64::from_le_bytes(v))
            .collect();
        let (query, _start_and_end) = values.split_at_checked(values.len().checked_sub(2)?)?;
        let services: Vec<&ServiceConfig> = config
            .services
            .iter()
            .filter(|s| !options.without_guide.contains(&s.item_id()))
            .filter(|s| {
                let ids = [s.network_id, transport_stream_id(config, s), s.service_id];
                let id = ids.iter().fold(0, |key, &id| key << 16 | i64::from(id));
                let pairs = query.as_chunks().0;
                pairs.iter().any(|&[mask, key]| id | mask == key)
            })
            .collect();
        if services.is_empty() && matches!(query, [0, _]) {
            return None;
        }
        tokio::time::sleep(options.guide_transfer * services.len() as u32).await;
        self.state().guide_answers += 1;
        Some(programs(config, &services))
    }

    async fn set_channel(&self, body: &[u8]) -> Option<Vec<u8>> {
        let ids: Vec<u16> = (0..3).map_while(|i| u16_at(body, 8 + 2 * i)).collect();
        let (id, mode) = (i32_at(body, 18)?, i32_at(body, 22)?);
        let valid = [i32_at(body, 0)?, i32_at(body, 4)?, i32_at(body, 14)?] == [26, 1, 1];
        if !valid || body.len() != 26 || mode != 2 {
            return None;
        }
        let config = &self.0.config;
        let service = config
            .services
            .iter()
            .find(|s| ids == [s.network_id, transport_stream_id(config, s), s.service_id]);
        tokio::time::sleep(self.0.options.launch).await;

        let mut state = self.state();
        let state = &mut *state;
        let service = service.map(|s| (s.item_id(), s.service_id));
        state.commands.push(Command::SetChannel {
            id,
            service: service.map_or(0, |(item, _)| item),
        });
        let Some(service) = service else {
            state.tuners.remove(&id);
            return None;
        };
        let refusals = self.0.options.relay_refusals;
        if let Some(tuner) = state.tuners.get_mut(&id) {
            tuner.service.send_replace(service);
            tuner.refusals = refusals;
        } else if state.tuners.len() < self.0.options.view_tuners {
            state.launched += 1;
            let tuner = Tuner {
                process: 1000 + state.launched,
                refusals,
                service: watch::Sender::new(service),
                pipe: Arc::default(),
            };
            state.tuners.insert(id, tuner);
        } else {
            return None;
        }
        if self.0.options.log {
            eprintln!("fake-edcb: tuner {id} on service {}", service.0);
        }
        Some(state.tuners[&id].process.to_le_bytes().to_vec())
    }

    async fn close(&self, id: i32) -> Option<Vec<u8>> {
        let closed = {
            let mut state = self.state();
            state.commands.push(Command::Close { id });
            state.tuners.remove(&id).is_some()
        };
        if !closed {
            return None;
        }
        tokio::time::sleep(self.0.options.exit).await;
        if self.0.options.log {
            eprintln!("fake-edcb: tuner {id} closed");
        }
        Some(Vec::new())
    }

    fn feed(&self, body: &[u8]) -> Option<Feed> {
        let process = i32_at(body, 0)?;
        let mut state = self.state();
        let tuner = state.tuners.values_mut().find(|t| t.process == process)?;
        if !self.0.options.srv_pipe {
            return None;
        }
        if tuner.refusals > 0 {
            tuner.refusals -= 1;
            return None;
        }
        let pipe = tuner.pipe.clone().try_lock_owned().ok()?;
        Some((tuner.service.subscribe(), pipe))
    }
}

async fn read_request(socket: &mut TcpStream) -> std::io::Result<(i32, Vec<u8>)> {
    let command = socket.read_i32_le().await?;
    let len = usize::try_from(socket.read_i32_le().await?).unwrap_or(usize::MAX);
    if len > MAX_REQUEST_BYTES {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; len];
    socket.read_exact(&mut body).await?;
    Ok((command, body))
}

async fn relay(mut socket: TcpStream, ts: TsSource, (mut service, _pipe): Feed) {
    let tuned = service.clone();
    let sending = async {
        socket.write_all(&wire::response(SUCCESS, &[])).await?;
        let mut packets = std::pin::pin!(ts.paced());
        let mut retarget = Retarget::default();
        while let Some(chunk) = packets.next().await {
            let mut chunk = chunk.to_vec();
            let (_, sid) = *tuned.borrow();
            retarget.apply(&mut chunk, sid);
            socket.write_all(&chunk).await?;
            let client_gone = matches!(socket.try_read(&mut [0]), Ok(0));
            if client_gone {
                break;
            }
        }
        Ok::<_, std::io::Error>(())
    };
    let closed = async { while service.changed().await.is_ok() {} };
    tokio::select! {
        _ = sending => {}
        () = closed => {}
    }
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let bytes = bytes.get(at..)?.first_chunk()?;
    Some(u16::from_le_bytes(*bytes))
}

fn i32_at(bytes: &[u8], at: usize) -> Option<i32> {
    let bytes = bytes.get(at..)?.first_chunk()?;
    Some(i32::from_le_bytes(*bytes))
}

/// The config names a channel, not its transport stream. Terrestrial ones use the network id, as
/// on air; the rest are numbered.
fn transport_stream_id(config: &Config, service: &ServiceConfig) -> u16 {
    if service.channel_type == "GR" {
        return service.network_id;
    }
    let same = |s: &ServiceConfig| s.channel == service.channel;
    let index = config.services.iter().position(same).unwrap_or(0);
    0x4000 + index as u16
}

fn channel_list(config: &Config) -> Vec<u8> {
    let line = |s: &ServiceConfig| {
        format!(
            "{}\t{}\t{}\t{}\t{}\t1\t0\t1\t1\t{}\r\n",
            s.name,
            s.channel_type,
            s.network_id,
            transport_stream_id(config, s),
            s.service_id,
            s.remote_control_key_id.unwrap_or(0),
        )
    };
    let lines: String = config.services.iter().map(line).collect();
    format!("\u{feff}{lines}").into_bytes()
}

fn service_info(config: &Config, s: &ServiceConfig) -> Vec<u8> {
    wire::structure(&[
        wire::u16s(&[s.network_id, transport_stream_id(config, s), s.service_id]),
        vec![1, 0],
        wire::string(""),
        wire::string(&s.name),
        wire::string(&s.channel_type),
        wire::string(""),
        vec![s.remote_control_key_id.unwrap_or(0)],
    ])
}

fn programs(config: &Config, services: &[&ServiceConfig]) -> Vec<u8> {
    let now = now_ms();
    let services = services.iter().map(|s| {
        let events: Vec<Vec<u8>> = schedule_around(s, &config.schedule, now)
            .iter()
            .map(|program| event(config, s, program))
            .collect();
        wire::structure(&[service_info(config, s), wire::vector(&events)])
    });
    wire::vector(&services.collect::<Vec<_>>())
}

/// A programme as the fake Mirakurun serves it, in EDCB's `EventInfo`.
fn event(config: &Config, s: &ServiceConfig, program: &Value) -> Vec<u8> {
    let int = |v: &Value| v.as_u64().unwrap_or(0);
    let text = |v: &Value| wire::string(v.as_str().unwrap_or(""));
    let tsid = transport_stream_id(config, s);
    let has_text = program.get("name").is_some();
    let short = has_text.then(|| vec![text(&program["name"]), text(&program["description"])]);
    let extended = program["extended"].as_object().map(|items| {
        let items = items
            .iter()
            .map(|(heading, body)| format!("- {heading}\r\n{}\r\n", body.as_str().unwrap_or("")));
        vec![wire::string(&items.collect::<String>())]
    });
    let genres = program["genres"].as_array().map(|genres| {
        let nibbles = ["lv1", "lv2", "un1", "un2"];
        let genre =
            |g: &Value| wire::structure(&[nibbles.map(|nibble| int(&g[nibble]) as u8).to_vec()]);
        vec![wire::vector(&genres.iter().map(genre).collect::<Vec<_>>())]
    });
    let video = vec![
        vec![
            int(&program["video"]["streamContent"]) as u8,
            int(&program["video"]["componentType"]) as u8,
            0,
        ],
        wire::string(""),
    ];
    let audios = program["audios"].as_array().map(|audios| {
        let audio = |a: &Value| {
            let sampling_rate = match int(&a["samplingRate"]) {
                16_000 => 1,
                22_050 => 2,
                24_000 => 3,
                32_000 => 5,
                44_100 => 6,
                48_000 => 7,
                _ => 0,
            };
            let fields = vec![
                2,
                int(&a["componentType"]) as u8,
                int(&a["componentTag"]) as u8,
                0x0f,
                0xff,
                0,
                u8::from(a["isMain"] == true),
                1,
                sampling_rate,
            ];
            wire::structure(&[fields, wire::string("")])
        };
        vec![wire::vector(&audios.iter().map(audio).collect::<Vec<_>>())]
    });
    let shared = program["relatedItems"].as_array().map(|items| {
        let item = |i: &Value| {
            let (sid, eid) = (int(&i["serviceId"]) as u16, int(&i["eventId"]) as u16);
            wire::structure(&[wire::u16s(&[s.network_id, tsid, sid, eid])])
        };
        vec![
            vec![1],
            wire::vector(&items.iter().map(item).collect::<Vec<_>>()),
        ]
    });
    let seconds = (int(&program["duration"]) / 1000) as i32;
    wire::structure(&[
        wire::u16s(&[
            s.network_id,
            tsid,
            s.service_id,
            int(&program["eventId"]) as u16,
        ]),
        vec![1],
        wire::system_time(int(&program["startAt"]) as i64),
        vec![1],
        seconds.to_le_bytes().to_vec(),
        wire::optional(short),
        wire::optional(extended),
        wire::optional(genres),
        wire::optional(Some(video)),
        wire::optional(audios),
        wire::optional(shared),
        wire::optional(None),
        vec![0],
    ])
}
