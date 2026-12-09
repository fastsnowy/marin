//! Recording thumbnails: a keyframe of a local file or the recorder's image, decoded off the UI
//! thread at the display aspect into small RGBA buffers, and a bounded cache of them that only the
//! rows on screen ask from.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use marin_core::{ColorMatrix, ColorRange, VideoFrame};
use marin_player_core::library::{RecordingEntry, RecordingSource, RecordingTarget};
use marin_source::RecorderClient;
use marin_ts::seek::{FileTsSource, TsSource, probe_ts, seek_keyframe};
use yuvutils_rs::{YuvPlanarImage, YuvRange, YuvStandardMatrix};

/// Thumbnails fit this box (twice the 128×72 they are drawn at): 144 KB of RGBA each.
pub const THUMB_W: u32 = 256;
pub const THUMB_H: u32 = 144;
pub const CACHE_CAP: usize = 160;
/// Requests waiting for a decoder. Scrolling past rows piles up requests for rows already gone,
/// so the oldest are dropped and the newest decode first.
const QUEUE_CAP: usize = 64;
pub const WORKERS: usize = 2;
/// Bytes read after a recording's keyframe; one MPEG-2 HD GOP fits.
const TS_READ: usize = 4 << 20;
const REMOTE_TIMEOUT: Duration = Duration::from_secs(15);

/// A decoded thumbnail: straight RGBA, `w`×`h`.
#[derive(Clone, Debug)]
pub struct Thumb {
    pub w: u32,
    pub h: u32,
    pub pixels: Arc<[u8]>,
}

impl PartialEq for Thumb {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.pixels, &other.pixels)
    }
}

/// What a thumbnail is of.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ThumbKey {
    LocalTs(PathBuf),
    Remote { url: String, source: RecordingSource },
}

/// Where the row's thumbnail comes from: a keyframe of the file, or the recorder's image.
pub fn thumb_key(entry: &RecordingEntry) -> Option<ThumbKey> {
    match &entry.target {
        RecordingTarget::Local(path) => Some(ThumbKey::LocalTs(path.clone())),
        RecordingTarget::Remote(program) => {
            let url = program.thumbnail_url.as_deref().map(str::trim).filter(|u| !u.is_empty())?;
            Some(ThumbKey::Remote { url: url.to_owned(), source: entry.source })
        }
    }
}

impl ThumbKey {
    /// Decodes on the calling thread, which must not be the UI thread. `client` is the server's
    /// client for a remote thumbnail.
    pub fn decode(&self, client: Option<&RecorderClient>) -> Option<Thumb> {
        match self {
            ThumbKey::LocalTs(path) => local_ts_thumbnail(path),
            ThumbKey::Remote { url, .. } => remote_thumbnail(client?, url),
        }
    }
}

/// What the cache has for a key.
#[derive(Clone, Debug, PartialEq)]
pub enum Lookup<V> {
    Ready(V),
    /// Not decodable: drawn as a placeholder and not retried until 更新.
    Failed,
    Pending,
}

enum Slot<V> {
    Ready { value: V, last_used: u64 },
    Failed,
}

/// Decoded values by key, at most `cap` of them, the least recently asked for going first, and
/// the queue of keys asked for and not decoded yet.
pub struct Cache<K, V> {
    cap: usize,
    slots: HashMap<K, Slot<V>>,
    queue: VecDeque<K>,
    /// Keys queued or being decoded, so a key is never decoded twice at once.
    queued: HashSet<K>,
    workers: usize,
    clock: u64,
    ready: usize,
}

impl<K: Clone + Eq + Hash, V: Clone> Cache<K, V> {
    pub fn new(cap: usize) -> Self {
        Cache { cap, slots: HashMap::new(), queue: VecDeque::new(), queued: HashSet::new(), workers: 0, clock: 0, ready: 0 }
    }

    /// The value of `key` if it is decoded; otherwise asks for it.
    pub fn get(&mut self, key: &K) -> Lookup<V> {
        self.clock += 1;
        match self.slots.get_mut(key) {
            Some(Slot::Ready { value, last_used }) => {
                *last_used = self.clock;
                Lookup::Ready(value.clone())
            }
            Some(Slot::Failed) => Lookup::Failed,
            None => {
                if self.queued.insert(key.clone()) {
                    self.queue.push_back(key.clone());
                    if self.queue.len() > QUEUE_CAP
                        && let Some(stale) = self.queue.pop_front()
                    {
                        self.queued.remove(&stale);
                    }
                }
                Lookup::Pending
            }
        }
    }

    /// How many more decoders to start for the queue, up to `max` running; they count as running.
    pub fn start_workers(&mut self, max: usize) -> usize {
        let wanted = self.queue.len().min(max.saturating_sub(self.workers));
        self.workers += wanted;
        wanted
    }

    /// The newest request, for a decoder. `None` means the decoder stops.
    pub fn next_request(&mut self) -> Option<K> {
        let next = self.queue.pop_back();
        if next.is_none() {
            self.workers -= 1;
        }
        next
    }

    /// Stores a decoded value (`None`: it failed), evicting the least recently asked for past the
    /// cap.
    pub fn insert(&mut self, key: K, decoded: Option<V>) {
        self.queued.remove(&key);
        let slot = match decoded {
            Some(value) => {
                self.ready += 1;
                Slot::Ready { value, last_used: self.clock }
            }
            None => Slot::Failed,
        };
        if let Some(Slot::Ready { .. }) = self.slots.insert(key, slot) {
            self.ready -= 1;
        }
        while self.ready > self.cap {
            let oldest = self.slots.iter().filter_map(|(k, s)| match s {
                Slot::Ready { last_used, .. } => Some((*last_used, k.clone())),
                Slot::Failed => None,
            });
            let Some((_, key)) = oldest.min_by_key(|(used, _)| *used) else { break };
            self.slots.remove(&key);
            self.ready -= 1;
        }
    }

    /// Forgets every value and pending request.
    pub fn clear(&mut self) {
        self.slots.clear();
        self.queue.clear();
        self.queued.clear();
        self.ready = 0;
    }

    pub fn ready(&self) -> usize {
        self.ready
    }
}

/// The largest size of `aspect` (width / height) inside `max_w`×`max_h`.
pub fn fit_size(aspect: f32, max_w: u32, max_h: u32) -> (u32, u32) {
    if aspect >= max_w as f32 / max_h as f32 {
        (max_w, ((max_w as f32 / aspect).round() as u32).clamp(1, max_h))
    } else {
        (((max_h as f32 * aspect).round() as u32).clamp(1, max_w), max_h)
    }
}

/// Where in a recording its thumbnail is taken: a tenth in, at most 15 seconds, past the opening
/// black and the station logo.
fn ts_thumb_time(duration_ms: u64) -> u64 {
    (duration_ms / 10).min(15_000)
}

/// A keyframe of the local recording at `path`, shrunk to the box at its display aspect. Reads the
/// head and tail to find the duration, then a few MiB at the keyframe, never the whole file.
pub fn local_ts_thumbnail(path: &Path) -> Option<Thumb> {
    let source = FileTsSource::open(path).ok()?;
    let probe = probe_ts(&source).ok()?;
    let (offset, mut input) = match seek_keyframe(&source, &probe, ts_thumb_time(probe.duration_ms)) {
        Ok(target) => (target.byte_offset, target.psi_packets),
        Err(_) => (0, probe.initial_psi.clone()),
    };
    let start = input.len();
    input.resize(start + TS_READ, 0);
    let mut filled = 0;
    while filled < TS_READ {
        match source.read_at(offset + filled as u64, &mut input[start + filled..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => filled += n,
        }
    }
    input.truncate(start + filled);
    let frame = marin_media::decode_first_frame(std::io::Cursor::new(input), Arc::new(AtomicBool::new(false))).ok()??;
    frame_thumbnail(&frame)
}

/// A decoded frame as RGBA, scaled into the box at its display aspect.
fn frame_thumbnail(frame: &VideoFrame) -> Option<Thumb> {
    let (w, h) = (frame.width, frame.height);
    let [y, u, v] = &frame.planes;
    let planar = YuvPlanarImage {
        y_plane: &y.data,
        y_stride: y.stride as u32,
        u_plane: &u.data,
        u_stride: u.stride as u32,
        v_plane: &v.data,
        v_stride: v.stride as u32,
        width: w,
        height: h,
    };
    let range = match frame.color.range {
        ColorRange::Limited => YuvRange::Limited,
        ColorRange::Full => YuvRange::Full,
    };
    let matrix = match frame.color.matrix {
        ColorMatrix::Bt709 => YuvStandardMatrix::Bt709,
        ColorMatrix::Bt601 => YuvStandardMatrix::Bt601,
    };
    let mut rgba = vec![0u8; w as usize * h as usize * 4];
    yuvutils_rs::yuv420_to_rgba(&planar, &mut rgba, w * 4, range, matrix).ok()?;
    let full = image::RgbaImage::from_raw(w, h, rgba)?;
    let (tw, th) = fit_size(frame.display_width() as f32 / h as f32, THUMB_W, THUMB_H);
    Some(thumb(image::imageops::thumbnail(&full, tw, th)))
}

fn thumb(image: image::RgbaImage) -> Thumb {
    let (w, h) = image.dimensions();
    Thumb { w, h, pixels: image.into_raw().into() }
}

/// An encoded image scaled down into the box.
fn decode_bytes(bytes: &[u8]) -> Option<Thumb> {
    let rgba = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let (tw, th) = fit_size(w as f32 / h as f32, THUMB_W.min(w), THUMB_H.min(h));
    Some(thumb(if (tw, th) == (w, h) { rgba } else { image::imageops::thumbnail(&rgba, tw, th) }))
}

/// The recorder's thumbnail image at `url`, fetched with its client.
fn remote_thumbnail(client: &RecorderClient, url: &str) -> Option<Thumb> {
    let bytes = marin_player_core::tokio_runtime().block_on(async {
        let response = client.http_client().get(url).timeout(REMOTE_TIMEOUT).send().await.ok()?.error_for_status().ok()?;
        response.bytes().await.ok()
    })?;
    decode_bytes(&bytes)
}

#[cfg(test)]
mod tests {
    use marin_core::chapter::{Chapter, ChapterKind};
    use marin_player_core::library::RecordingEntry;
    use marin_source::{RecordedProgram, RecorderKind};

    use super::*;

    #[test]
    fn the_newest_requests_decode_first_and_old_ones_are_dropped() {
        let mut cache: Cache<u32, u32> = Cache::new(8);
        for key in 0..70 {
            assert_eq!(cache.get(&key), Lookup::Pending);
        }
        assert_eq!(cache.get(&69), Lookup::Pending, "asked twice, queued once");
        assert_eq!(cache.start_workers(WORKERS), 2);
        assert_eq!(cache.start_workers(WORKERS), 0, "both running");
        assert_eq!(cache.next_request(), Some(69));
        assert_eq!(cache.get(&69), Lookup::Pending);
        assert_eq!(cache.next_request(), Some(68), "69 is being decoded, not queued again");
        cache.insert(69, Some(69));
        assert_eq!(cache.get(&69), Lookup::Ready(69));
        let mut rest = Vec::new();
        while let Some(key) = cache.next_request() {
            rest.push(key);
        }
        assert_eq!(rest.len(), QUEUE_CAP - 2);
        assert_eq!(rest.last(), Some(&6), "the six oldest were dropped");
        assert_eq!(cache.start_workers(WORKERS), 0, "nothing queued");
    }

    #[test]
    fn past_the_cap_the_least_recently_asked_for_goes() {
        let mut cache: Cache<u32, &str> = Cache::new(2);
        for key in [1, 2] {
            cache.get(&key);
        }
        cache.insert(1, Some("one"));
        cache.insert(2, Some("two"));
        assert_eq!(cache.get(&1), Lookup::Ready("one"));
        cache.get(&3);
        cache.insert(3, Some("three"));
        assert_eq!(cache.ready(), 2);
        assert_eq!(cache.get(&1), Lookup::Ready("one"));
        assert_eq!(cache.get(&3), Lookup::Ready("three"));
        assert_eq!(cache.get(&2), Lookup::Pending, "evicted, asked again");
        cache.insert(4, None);
        assert_eq!(cache.get(&4), Lookup::Failed);
        cache.clear();
        assert_eq!((cache.ready(), cache.get(&1)), (0, Lookup::Pending));
    }

    #[test]
    fn three_sync_bytes_are_not_a_thumbnail() {
        let path = std::env::temp_dir().join(format!("marin-shell-library-thumb-{}.ts", std::process::id()));
        std::fs::write(&path, [0x47; 188 * 3]).unwrap();
        assert!(local_ts_thumbnail(&path).is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn thumbnails_fit_the_box_at_the_display_aspect() {
        assert_eq!(fit_size(16. / 9., 256, 144), (256, 144));
        assert_eq!(fit_size(4. / 3., 256, 144), (192, 144));
        assert_eq!(fit_size(2.35, 256, 144), (256, 109));
        assert_eq!(ts_thumb_time(30 * 60_000), 15_000);
        assert_eq!(ts_thumb_time(60_000), 6_000);
    }

    #[test]
    #[ignore = "reads fixtures/sample.ts, which marin-shell's CI jobs cannot generate; run with --ignored"]
    fn a_local_recording_thumbnail_is_a_small_keyframe_at_the_display_aspect() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts");
        assert!(path.exists(), "{}: missing. Run scripts/make-fixture.sh first.", path.display());
        // 1440×1080 pixels shown at 16:9.
        let thumb = local_ts_thumbnail(&path).expect("a keyframe decodes");
        assert_eq!((thumb.w, thumb.h), (THUMB_W, THUMB_H));
        assert_eq!(thumb.pixels.len(), (THUMB_W * THUMB_H * 4) as usize);
        // testsrc is colourful, not a black or grey frame.
        assert!(thumb.pixels.as_chunks::<4>().0.iter().any(|px| px[0].abs_diff(px[1]) > 64 || px[1].abs_diff(px[2]) > 64));
    }

    #[test]
    fn an_encoded_image_shrinks_into_the_box() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(400, 300, image::Rgba([200, 10, 10, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let thumb = decode_bytes(&png).unwrap();
        assert_eq!((thumb.w, thumb.h), (192, 144));
        assert_eq!(&thumb.pixels[..4], &[200, 10, 10, 255]);
        assert!(decode_bytes(b"not an image").is_none());
    }

    #[test]
    fn a_remote_recording_thumbnail_comes_from_its_url() {
        let program = RecordedProgram {
            id: "9".into(),
            title: "#1".into(),
            series_title: String::new(),
            episode: None,
            description: None,
            extended: None,
            channel_name: None,
            start_at: 0,
            duration_ms: 0,
            size_bytes: None,
            stream_url: String::new(),
            is_mpeg_ts: true,
            thumbnail_url: Some("http://konomi/thumb/9.webp".into()),
            chapters: vec![Chapter { start_ms: 0, end_ms: None, title: "CM".into(), kind: ChapterKind::Commercial }],
            backend: RecorderKind::KonomiTv,
        };
        let entry = RecordingEntry::from_recorded(program.clone());
        assert_eq!(thumb_key(&entry), Some(ThumbKey::Remote { url: "http://konomi/thumb/9.webp".into(), source: RecordingSource::KonomiTv }));
        let blank = RecordingEntry::from_recorded(RecordedProgram { thumbnail_url: Some("  ".into()), ..program });
        assert_eq!(thumb_key(&blank), None);
        let local = RecordingEntry { target: RecordingTarget::Local("/rec/a.ts".into()), ..blank };
        assert_eq!(thumb_key(&local), Some(ThumbKey::LocalTs("/rec/a.ts".into())));
    }
}
