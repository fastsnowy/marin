//! Recording reservations through the external recorder (EPGStation, else KonomiTV) the
//! settings name. Requests run on their own threads on the shared Tokio runtime; the window
//! takes in their replies on its tick.

use std::sync::mpsc;

use marin_player_core::guide_grid::ReserveIndex;
use marin_player_core::state::Settings;
use marin_source::{ProgramId, RecorderClient, Reservation};

/// What a request thread reports back. `generation` ties it to the recorder settings it was
/// sent under, so a reply from a server that is no longer configured is dropped.
enum Msg {
    Reserves { generation: u64, result: Result<Vec<Reservation>, String> },
    Added { generation: u64, program: ProgramId, result: Result<Reservation, String> },
    Deleted { generation: u64, program: Option<ProgramId>, reserve: String, result: Result<(), String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListState {
    Loading,
    Loaded,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Busy {
    Add(ProgramId),
    Delete { program: Option<ProgramId>, reserve: String },
}

/// The result of the last add or cancel, shown in the details or reservation list pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub program: Option<ProgramId>,
    pub reserve: Option<String>,
    pub text: String,
    pub error: bool,
}

pub struct Recorder {
    /// The EPGStation and KonomiTV URLs `client` was built from, to notice when they change.
    key: Option<(Option<String>, Option<String>)>,
    /// `None` when no recorder is set up, or its URL is not valid.
    client: Option<RecorderClient>,
    pub reserves: ReserveIndex,
    pub state: ListState,
    generation: u64,
    /// The add or cancel currently in flight. One request at a time.
    pub busy: Option<Busy>,
    pub note: Option<Note>,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
}

impl Default for Recorder {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Recorder { key: None, client: None, reserves: ReserveIndex::default(), state: ListState::Loading, generation: 0, busy: None, note: None, tx, rx }
    }
}

impl Recorder {
    pub fn configured(&self) -> bool {
        self.client.is_some()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    pub fn busy_for_program(&self, id: ProgramId) -> bool {
        matches!(
            &self.busy,
            Some(Busy::Add(p)) | Some(Busy::Delete { program: Some(p), .. }) if *p == id
        )
    }

    pub fn busy_reserve_id(&self) -> Option<&str> {
        match &self.busy {
            Some(Busy::Delete { reserve, .. }) => Some(reserve.as_str()),
            _ => None,
        }
    }

    /// Follows the settings: a new server clears what the old one reported and fetches its
    /// reservations; no server clears everything. Returns whether anything changed.
    pub fn sync(&mut self, s: &Settings) -> bool {
        let key = (s.effective_epgstation_url().map(str::to_owned), s.effective_konomitv_url().map(str::to_owned));
        if self.key.as_ref() == Some(&key) {
            return false;
        }
        self.key = Some(key);
        self.client = s.reservation_client();
        self.generation += 1;
        self.reserves = ReserveIndex::default();
        self.busy = None;
        self.note = None;
        self.fetch();
        true
    }

    /// Runs one request on its own thread and posts the reply. Returns false when nothing was sent.
    fn request<F, Fut>(&self, f: F) -> bool
    where
        F: FnOnce(RecorderClient) -> Fut + Send + 'static,
        Fut: Future<Output = Msg>,
    {
        let Some(client) = self.client.clone() else { return false };
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new().name("marin-recorder".into()).spawn(move || {
            let msg = marin_player_core::tokio_runtime().block_on(f(client));
            let _ = tx.send(msg);
        });
        if let Err(e) = &spawned {
            eprintln!("marin: recorder thread: {e}");
        }
        spawned.is_ok()
    }

    pub fn fetch(&mut self) {
        let generation = self.generation;
        if self.request(move |c| async move { Msg::Reserves { generation, result: c.reserves().await.map_err(|e| e.to_string()) } }) {
            self.state = ListState::Loading;
        }
    }

    pub fn add(&mut self, program: ProgramId) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(Busy::Add(program));
        self.note = None;
        let generation = self.generation;
        if !self.request(move |c| async move { Msg::Added { generation, program, result: c.add_reserve(program).await.map_err(|e| e.to_string()) } }) {
            self.busy = None;
        }
    }

    pub fn delete(&mut self, program: Option<ProgramId>, reserve: String) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(Busy::Delete { program, reserve: reserve.clone() });
        self.note = None;
        let generation = self.generation;
        let sent = self.request(move |c| async move {
            let result = c.delete_reserve(&reserve).await.map_err(|e| e.to_string());
            Msg::Deleted { generation, program, reserve, result }
        });
        if !sent {
            self.busy = None;
        }
    }

    /// Takes in the replies so far. After an add or cancel goes through, fetches the list again
    /// so it shows what the server made of it. Returns whether anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        let mut refetch = false;
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Reserves { generation, result } if generation == self.generation => {
                    match result {
                        Ok(list) => {
                            println!("guide: {} reservations", list.len());
                            self.reserves = ReserveIndex::new(list);
                            self.state = ListState::Loaded;
                        }
                        Err(e) => {
                            eprintln!("marin: reservations: {e}");
                            self.state = ListState::Failed(e);
                        }
                    }
                    changed = true;
                }
                Msg::Added { generation, program, result } if generation == self.generation => {
                    self.busy = None;
                    let (reserve, text, error) = match result {
                        Ok(r) => {
                            let id = r.id.clone();
                            println!("guide: reserved program {program} as {id}");
                            self.reserves.insert(r);
                            refetch = true;
                            (Some(id), "録画予約しました".to_owned(), false)
                        }
                        Err(e) => {
                            eprintln!("marin: reserve {program}: {e}");
                            (None, format!("予約できませんでした: {e}"), true)
                        }
                    };
                    self.note = Some(Note { program: Some(program), reserve, text, error });
                    changed = true;
                }
                Msg::Deleted { generation, program, reserve, result } if generation == self.generation => {
                    self.busy = None;
                    let (text, error) = match result {
                        Ok(()) => {
                            println!("guide: cancelled reservation {reserve}");
                            self.reserves.remove(&reserve);
                            refetch = true;
                            ("予約を取り消しました".to_owned(), false)
                        }
                        Err(e) => {
                            eprintln!("marin: cancel reservation {reserve}: {e}");
                            (format!("取り消せませんでした: {e}"), true)
                        }
                    };
                    self.note = Some(Note { program, reserve: Some(reserve), text, error });
                    changed = true;
                }
                _ => {}
            }
        }
        if refetch {
            self.fetch();
        }
        changed
    }
}
