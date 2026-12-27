//! The demux thread (reads packets, decodes and resamples audio, queues video packets), the video
//! thread (decodes MPEG-2, deinterlaces with bwdif, converts to `VideoFrame`), and the field
//! decoder they share with one-shot decoding.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use ffmpeg_next::{self as ffmpeg, ChannelLayout, Packet, Rational, Rescale, decoder, filter, format, frame, media};
use marin_core::{ColorInfo, ColorMatrix, ColorRange, Plane, Pts90k, VideoFrame};
use marin_ts::Pid;

use crate::startup::Mark;
use crate::sync::{Clock, Continuity, PushStatus, Stamp};
use crate::tracks::{DualMono, Known, Selection, Tracks, adts_dual_mono};
use crate::{PmtWatch, Shared};

/// Demux reads ahead until audio has this much queued and video this many packets.
const AUDIO_AHEAD_MS: u32 = 300;
const VIDEO_AHEAD_PACKETS: usize = 30;
/// Hard cap on queued compressed video, reached only when audio stays short.
const MAX_VIDEO_BYTES: usize = 64 << 20;
/// How far behind the audio clock the front of `PacketQueue` must fall before skipping ahead to
/// a fresher keyframe (0.5 s). Normal playback jitter stays well below this, while a minimized or
/// occluded window triggers pruning before a multi-second backlog builds up.
const SKIP_LAG_TICKS: i64 = 45_000;
/// While catching up after a skip, `deliver` skips `present()` (YUV→BGRA) and queuing for frames
/// still more than 50 ms behind the audio clock.
const CATCHUP_PRESENT_SLACK_TICKS: i64 = 4_500;
/// Upper bound on consecutive frames whose `present()` may be skipped during catch-up (~2 s at
/// 59.94p), so a slow CPU never stops outputting frames.
const CATCHUP_MAX_SKIP_FRAMES: usize = 120;

const DEINTERLACE: &str = "bwdif=mode=send_field:parity=auto:deint=all,format=yuv420p";

pub(crate) struct VideoInput {
    pub index: usize,
    pub decoder: decoder::Video,
    pub time_base: Rational,
    pub frame_rate: Rational,
}

pub(crate) struct AudioInput {
    pub index: usize,
    pub decoder: decoder::Audio,
    pub time_base: Rational,
    /// PTS just past the last decoded frame, for frames that come without one.
    pub next: Option<Pts90k>,
}

/// The first stream of `kind` in the PMT, which is the main one on ISDB. Not
/// `av_find_best_stream`: it skips audio whose sample rate is not known, and nothing probes it.
fn first_stream(input: &format::context::Input, kind: media::Type) -> Result<format::stream::Stream<'_>, ffmpeg::Error> {
    input.streams().find(|s| s.parameters().medium() == kind).ok_or(ffmpeg::Error::StreamNotFound)
}

pub(crate) fn open_video(input: &format::context::Input, index: usize) -> Result<VideoInput, ffmpeg::Error> {
    let v = input.stream(index).ok_or(ffmpeg::Error::StreamNotFound)?;
    Ok(VideoInput {
        index: v.index(),
        decoder: ffmpeg::codec::Context::from_parameters(v.parameters())?.decoder().video()?,
        time_base: v.time_base(),
        frame_rate: v.avg_frame_rate(),
    })
}

pub(crate) fn open_audio(input: &format::context::Input, index: usize, dual_mono: DualMono) -> Result<AudioInput, ffmpeg::Error> {
    let a = input.stream(index).ok_or(ffmpeg::Error::StreamNotFound)?;
    let params = a.parameters();
    let decoder = if matches!(params.id(), ffmpeg::codec::Id::AAC | ffmpeg::codec::Id::AAC_LATM) {
        let codec = ffmpeg::decoder::find(params.id()).ok_or(ffmpeg::Error::DecoderNotFound)?;
        let mut opts = ffmpeg::Dictionary::new();
        opts.set("dual_mono_mode", dual_mono.option());
        ffmpeg::codec::Context::from_parameters(params)?.decoder().open_as_with(codec, opts)?.audio()?
    } else {
        ffmpeg::codec::Context::from_parameters(params)?.decoder().audio()?
    };
    Ok(AudioInput {
        index: a.index(),
        decoder,
        time_base: a.time_base(),
        next: None,
    })
}

/// Opens the video stream on `pid`, or the first one for `None` or a PID that is not a video.
fn select_video(input: &format::context::Input, pid: Option<Pid>) -> Result<VideoInput, ffmpeg::Error> {
    let first = first_stream(input, media::Type::Video)?;
    let picked = pid.and_then(|pid| {
        input.streams().find(|s| s.id() as u16 == pid.value() && s.parameters().medium() == media::Type::Video)
    });
    open_video(input, picked.unwrap_or(first).index())
}

/// Packets read while looking for the streams, kept to be decoded afterwards. Past
/// [`crate::MAX_PREFETCHED_BYTES`] the oldest go.
#[derive(Default)]
pub(crate) struct Prefetched {
    packets: VecDeque<Packet>,
    bytes: usize,
}

impl Prefetched {
    pub fn push(&mut self, packet: Packet) {
        self.bytes += packet.size();
        self.packets.push_back(packet);
        while self.bytes > crate::MAX_PREFETCHED_BYTES {
            let Some(oldest) = self.packets.pop_front() else { break };
            self.bytes -= oldest.size();
        }
    }

    pub fn into_packets(self) -> VecDeque<Packet> {
        self.packets
    }
}

fn to_pts90k(ts: i64, time_base: Rational) -> Pts90k {
    Pts90k::new(ts.rescale(time_base, Rational(1, Pts90k::HZ as i32)) as u64)
}

/// The decode timestamp of a packet, for spotting discontinuities.
fn packet_time(packet: &Packet, time_base: Rational) -> Option<Pts90k> {
    packet.dts().or(packet.pts()).map(|ts| to_pts90k(ts, time_base))
}

/// The presentation (or decode) timestamp of a packet, for catch-up comparison against the clock.
fn packet_display_time(packet: &Packet, time_base: Rational) -> Option<Pts90k> {
    packet.pts().or(packet.dts()).map(|ts| to_pts90k(ts, time_base))
}

/// Reads the next packet. `None` at the end of the input, on cancel, or on an I/O error.
pub(crate) fn read_packet(input: &mut format::context::Input) -> Option<Packet> {
    loop {
        let mut packet = Packet::empty();
        match packet.read(input) {
            Ok(()) => return Some(packet),
            // A damaged packet; the demuxer resyncs on the next one.
            Err(ffmpeg::Error::InvalidData) => continue,
            Err(ffmpeg::Error::Eof | ffmpeg::Error::Exit) => return None,
            Err(e) => {
                eprintln!("marin-media: demux: {e}");
                return None;
            }
        }
    }
}

/// What the demux thread hands the video thread.
pub(crate) enum VideoItem {
    Packet {
        packet: Packet,
        stamp: Option<Stamp>,
    },
    /// The stream's timestamps jumped back: finish the frames before it and start a new epoch.
    Discontinuity,
    /// Switch to another video track; the next item is its keyframe.
    Switch(VideoInput),
}

/// One item popped from [`PacketQueue`] along with any catch-up state accumulated before it.
pub(crate) struct Popped {
    pub item: VideoItem,
    /// Older packets were pruned before this item, so the decoder and deinterlacer must reset.
    pub skipped: bool,
    /// Number of `Discontinuity` markers pruned before this item.
    pub skipped_epochs: u32,
}

/// Compressed video from the demux thread to the video thread.
#[derive(Default)]
pub(crate) struct PacketQueue {
    state: Mutex<Packets>,
    changed: Condvar,
}

#[derive(Default)]
struct Packets {
    queue: VecDeque<VideoItem>,
    bytes: usize,
    finished: bool,
    skipped: bool,
    skipped_epochs: u32,
}

impl PacketQueue {
    fn push(&self, item: VideoItem) {
        let mut s = self.state.lock().unwrap();
        if let VideoItem::Packet { packet, .. } = &item {
            s.bytes += packet.size();
        }
        s.queue.push_back(item);
        drop(s);
        self.changed.notify_all();
    }

    fn finish(&self) {
        self.state.lock().unwrap().finished = true;
        self.changed.notify_all();
    }

    /// Blocks until an item arrives. `None` once the stream ended and the queue is empty, or on stop.
    fn pop(&self, stop: &AtomicBool, clock: &Clock) -> Option<Popped> {
        let mut s = self.state.lock().unwrap();
        loop {
            if stop.load(Ordering::Acquire) {
                return None;
            }
            if let Some(now_clock) = clock.at(Instant::now()) {
                prune_behind_locked(&mut s, now_clock);
            }
            if let Some(item) = s.queue.pop_front() {
                if let VideoItem::Packet { packet, .. } = &item {
                    s.bytes = s.bytes.saturating_sub(packet.size());
                }
                let skipped = std::mem::take(&mut s.skipped);
                let skipped_epochs = std::mem::take(&mut s.skipped_epochs);
                drop(s);
                self.changed.notify_all();
                return Some(Popped { item, skipped, skipped_epochs });
            }
            if s.finished {
                return None;
            }
            s = self.changed.wait(s).unwrap();
        }
    }

    /// Blocks while both decoders have enough input. Returns `false` on stop. Without video only
    /// the audio counts.
    ///
    /// While the video thread is blocked (e.g. minimized or occluded window), prunes stale GOPs
    /// that have fallen behind `clock` so compressed packets never accumulate into a multi-second
    /// fast-forward backlog or stall audio at `MAX_VIDEO_BYTES`.
    fn wait_for_room(&self, stop: &AtomicBool, clock: &Clock, has_video: bool, clock_low: impl Fn() -> bool) -> bool {
        let mut s = self.state.lock().unwrap();
        loop {
            if stop.load(Ordering::Acquire) {
                return false;
            }
            if let Some(now_clock) = clock.at(Instant::now()) {
                prune_behind_locked(&mut s, now_clock);
            }
            let video_low = has_video && s.queue.len() < VIDEO_AHEAD_PACKETS;
            if (video_low || clock_low()) && s.bytes < MAX_VIDEO_BYTES {
                return true;
            }
            // The audio callback never signals, so poll for the audio side draining.
            s = self.changed.wait_timeout(s, Duration::from_millis(10)).unwrap().0;
        }
    }

    pub fn wake(&self) {
        let _s = self.state.lock().unwrap();
        self.changed.notify_all();
    }
}

/// Drops stale video GOPs ahead of a fresher keyframe when the queue front has fallen at least
/// `SKIP_LAG_TICKS` behind `clock`. Preserves the latest `VideoItem::Switch` and tracks any
/// skipped `Discontinuity` epochs so decoding resumes cleanly on the right track and epoch.
fn prune_behind_locked(s: &mut Packets, clock: Stamp) -> bool {
    let Some((first_idx, first_stamp)) = s.queue.iter().enumerate().find_map(|(i, item)| match item {
        VideoItem::Packet { stamp: Some(st), .. } => Some((i, *st)),
        _ => None,
    }) else {
        return false;
    };
    let Some(front_lag) = first_stamp.lag_behind(clock) else {
        return false;
    };
    if front_lag < SKIP_LAG_TICKS {
        return false;
    }

    let mut seen_packet = false;
    let mut best_same_epoch_behind: Option<usize> = None;
    let mut first_same_epoch_ahead: Option<(usize, i64)> = None;
    let mut best_older_epoch: Option<usize> = None;

    for (i, item) in s.queue.iter().enumerate() {
        if let VideoItem::Packet { packet, stamp } = item {
            if seen_packet
                && packet.is_key()
                && let Some(st) = *stamp
            {
                match st.epoch.cmp(&clock.epoch) {
                    std::cmp::Ordering::Equal => {
                        let lag = clock.pts.since(st.pts);
                        if lag >= 0 {
                            best_same_epoch_behind = Some(i);
                        } else if first_same_epoch_ahead.is_none() {
                            first_same_epoch_ahead = Some((i, -lag));
                        }
                    }
                    std::cmp::Ordering::Less => {
                        best_older_epoch = Some(i);
                    }
                    std::cmp::Ordering::Greater => {}
                }
            }
            seen_packet = true;
        }
    }

    let target = if let Some(idx) = best_same_epoch_behind {
        Some(idx)
    } else if let Some((idx, ahead_wait)) = first_same_epoch_ahead
        && (first_stamp.epoch < clock.epoch
            || ahead_wait <= front_lag.min(SKIP_LAG_TICKS)
            || s.bytes >= MAX_VIDEO_BYTES / 2)
    {
        Some(idx)
    } else {
        best_older_epoch
    };

    if let Some(target) = target {
        drop_prefix_locked(s, target);
        return true;
    }

    // Emergency cap for malformed streams without keyframe flags: prevent audio starvation.
    if s.bytes >= MAX_VIDEO_BYTES && first_idx + 1 < s.queue.len() {
        let mut drop_to = 0;
        let mut remaining_bytes = s.bytes;
        for (i, item) in s.queue.iter().enumerate() {
            if remaining_bytes < MAX_VIDEO_BYTES / 2 {
                break;
            }
            if let VideoItem::Packet { packet, .. } = item {
                remaining_bytes = remaining_bytes.saturating_sub(packet.size());
            }
            drop_to = i + 1;
        }
        if drop_to > 0 {
            drop_prefix_locked(s, drop_to);
            return true;
        }
    }

    false
}

fn drop_prefix_locked(s: &mut Packets, count: usize) {
    let mut latest_switch: Option<VideoInput> = None;
    let mut dropped_packet = false;
    for _ in 0..count {
        match s.queue.pop_front() {
            Some(VideoItem::Packet { packet, .. }) => {
                s.bytes = s.bytes.saturating_sub(packet.size());
                dropped_packet = true;
            }
            Some(VideoItem::Discontinuity) => {
                s.skipped_epochs += 1;
            }
            Some(VideoItem::Switch(v)) => {
                latest_switch = Some(v);
            }
            None => break,
        }
    }
    if let Some(v) = latest_switch {
        s.queue.push_front(VideoItem::Switch(v));
    }
    if dropped_packet {
        s.skipped = true;
    }
}

struct DemuxState {
    tracks: Tracks,
    known: Known,
    pmt_version: u64,
    stream_count: usize,
    selection: Selection,
    selection_gen: u64,
    /// `None` in a stream that was opened without video, which nothing would decode.
    active_video: Option<(usize, Rational)>,
    pending_video: Option<usize>,
    active_dual_mono: DualMono,
    captions: HashMap<usize, (Pid, Rational, marin_caption::Decoder)>,
}

impl DemuxState {
    fn sync_captions(&mut self, input: &format::context::Input) {
        for c in &self.tracks.captions {
            if let Some(stream) = input.stream(c.index) {
                self.captions.entry(c.index).or_insert_with(|| (c.pid, stream.time_base(), marin_caption::Decoder::new()));
            }
        }
    }

    fn refresh_tracks<T>(&mut self, input: &format::context::Input, pmt: &PmtWatch, shared: &Shared<T>, force: bool) -> bool {
        let pmt_version = pmt.version();
        let stream_count = input.streams().len();
        if !force && pmt_version == self.pmt_version && stream_count == self.stream_count {
            return false;
        }
        self.pmt_version = pmt_version;
        self.stream_count = stream_count;
        let latest_pmt = pmt.latest();
        let next = Tracks::read(input, latest_pmt.as_ref(), &self.known);
        if next == self.tracks {
            return false;
        }
        self.tracks = next.clone();
        *shared.tracks.lock().unwrap() = next;
        self.sync_captions(input);
        true
    }

    fn apply_selection(
        &mut self,
        input: &format::context::Input,
        audio: &mut Option<AudioInput>,
        resampler: &mut Option<AudioResampler>,
        audio_continuity: &mut Continuity,
    ) {
        if let Some(v) = self.tracks.video_for(self.selection.video)
            && let Some((active, _)) = self.active_video
        {
            self.pending_video = (v.index != active).then_some(v.index);
        }
        if let Some(a) = self.tracks.audio_for(self.selection.audio)
            && (audio.as_ref().is_none_or(|active| a.index != active.index) || self.selection.dual_mono != self.active_dual_mono)
        {
            match open_audio(input, a.index, self.selection.dual_mono) {
                Ok(next) => {
                    *audio = Some(next);
                    self.active_dual_mono = self.selection.dual_mono;
                    *resampler = None;
                    *audio_continuity = Continuity::default();
                }
                Err(e) => eprintln!("marin-media: audio switch: {e}"),
            }
        }
    }
}

/// Places a caption PTS in the epoch matching the audio stream's position (the video's in a stream
/// without audio): if a splice or loop jumped back on one stream before the other, adjusts by one
/// epoch so the caption lands on the side of the jump its PTS belongs to.
pub(crate) fn caption_epoch(audio_epoch: u32, last_audio: Option<Pts90k>, pts: Pts90k) -> u32 {
    const SPLICE_THRESHOLD: i64 = 3 * Pts90k::HZ as i64;
    let Some(last) = last_audio else { return audio_epoch };
    let diff = pts.since(last);
    if diff < -SPLICE_THRESHOLD {
        audio_epoch + 1
    } else if diff > SPLICE_THRESHOLD {
        audio_epoch.saturating_sub(1)
    } else {
        audio_epoch
    }
}

/// Audio and video jump back at different packets, so each stream counts its own epochs. A jump
/// shifts every stream of a program, so the counts agree once both have crossed it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_demux<T>(
    mut input: format::context::Input,
    pmt: Arc<PmtWatch>,
    initial_tracks: Tracks,
    initial_selection: Selection,
    video: Option<(usize, Rational)>,
    mut audio: Option<AudioInput>,
    mut prefetched: VecDeque<Packet>,
    shared: Arc<Shared<T>>,
) {
    let mut state = DemuxState {
        pmt_version: pmt.version(),
        stream_count: input.streams().len(),
        tracks: initial_tracks,
        known: Known::default(),
        selection: initial_selection,
        selection_gen: shared.selection_gen.load(Ordering::Acquire),
        active_video: video,
        pending_video: None,
        active_dual_mono: initial_selection.dual_mono,
        captions: HashMap::new(),
    };
    state.sync_captions(&input);

    let mut resampler: Option<AudioResampler> = None;
    let (mut video_continuity, mut audio_continuity) = (Continuity::default(), Continuity::default());
    let mut video_epoch = 0u32;
    let mut audio_epoch = 0u32;
    let clock_low = || {
        let ahead_ms = if shared.has_audio.load(Ordering::Acquire) {
            shared.audio.queued_ms()
        } else {
            shared.video_timeline.ahead_ms(shared.clock.at(Instant::now()))
        };
        ahead_ms < AUDIO_AHEAD_MS
    };
    while shared.packets.wait_for_room(&shared.stop, &shared.clock, video.is_some(), clock_low) {
        let mut need_apply = state.refresh_tracks(&input, &pmt, &shared, false);
        let sel_gen = shared.selection_gen.load(Ordering::Acquire);
        if sel_gen != state.selection_gen {
            state.selection_gen = sel_gen;
            state.selection = *shared.selection.lock().unwrap();
            need_apply = true;
        }
        if need_apply {
            state.apply_selection(&input, &mut audio, &mut resampler, &mut audio_continuity);
        }

        let Some(packet) = prefetched.pop_front().or_else(|| read_packet(&mut input)) else { break };

        if state.refresh_tracks(&input, &pmt, &shared, false) {
            state.apply_selection(&input, &mut audio, &mut resampler, &mut audio_continuity);
        }
        if audio.is_some() && !shared.has_audio.load(Ordering::Acquire) {
            // Audio joined a stream that had none: it takes over the clock where the video is.
            audio_epoch = video_epoch;
            shared.has_audio.store(true, Ordering::Release);
        }

        let stream_index = packet.stream();
        if state.pending_video == Some(stream_index) && packet.is_key() {
            match open_video(&input, stream_index) {
                Ok(v) => {
                    state.active_video = Some((v.index, v.time_base));
                    state.pending_video = None;
                    video_continuity = Continuity::default();
                    if let Some(t) = packet_time(&packet, v.time_base) {
                        video_continuity.jumped_back(t);
                    }
                    let stamp = packet_display_time(&packet, v.time_base).map(|pts| Stamp { epoch: video_epoch, pts });
                    if let Some(stamp) = stamp
                        && audio.is_none()
                    {
                        shared.video_timeline.extend(stamp);
                    }
                    shared.packets.push(VideoItem::Switch(v));
                    shared.packets.push(VideoItem::Packet { packet, stamp });
                }
                Err(e) => eprintln!("marin-media: video switch: {e}"),
            }
            continue;
        }

        if let Some((_, time_base)) = state.active_video.filter(|(index, _)| *index == stream_index) {
            let pts = packet.pts().map_or(0, |t| to_pts90k(t, time_base).ticks());
            shared.startup.mark_with(Mark::FirstVideoPacket, format_args!("pts={pts}"));
            if packet.is_key() {
                shared.startup.mark_with(Mark::FirstKeyframe, format_args!("pts={pts}"));
            }
            if packet_time(&packet, time_base).is_some_and(|t| video_continuity.jumped_back(t)) {
                shared.packets.push(VideoItem::Discontinuity);
                video_epoch += 1;
            }
            let stamp = packet_display_time(&packet, time_base).map(|pts| Stamp { epoch: video_epoch, pts });
            if let Some(stamp) = stamp
                && audio.is_none()
            {
                shared.video_timeline.extend(stamp);
            }
            shared.packets.push(VideoItem::Packet { packet, stamp });
        } else if state.tracks.audio.iter().any(|a| a.index == stream_index) {
            if let Some(dm) = packet.data().and_then(adts_dual_mono)
                && state.known.set_dual_mono(stream_index, dm)
            {
                state.refresh_tracks(&input, &pmt, &shared, true);
            }
            if let Some(audio) = audio.as_mut().filter(|a| a.index == stream_index) {
                if packet_time(&packet, audio.time_base).is_some_and(|t| audio_continuity.jumped_back(t)) {
                    audio.decoder.flush();
                    audio.next = None;
                    audio_epoch += 1;
                }
                decode_audio(audio, audio_epoch, &packet, &mut resampler, &shared);
            }
        } else if let Some((pid, tb, dec)) = state.captions.get_mut(&stream_index) {
            let Some(data) = packet.data() else { continue };
            let (pid, tb) = (*pid, *tb);
            let decoded = dec.decode(data);
            let (last, epoch) = match &audio {
                Some(_) => (audio_continuity.last(), audio_epoch),
                None => (video_continuity.last(), video_epoch),
            };
            let langs_changed = state.known.set_languages(stream_index, dec.languages());
            if !decoded.is_empty()
                && let Some(pts) = packet.pts().or(packet.dts()).map(|ts| to_pts90k(ts, tb)).or(last)
            {
                let epoch = caption_epoch(epoch, last, pts);
                for cap in decoded {
                    shared.captions.push(pid, cap.language, Stamp { epoch, pts }, cap.screen);
                }
            }
            if langs_changed {
                state.refresh_tracks(&input, &pmt, &shared, true);
            }
        }
    }
    shared.packets.finish();
}

/// Resampler paired with the input audio format it was created for, so broadcast transitions
/// (such as 5.1ch programme to 2.0ch commercial breaks) rebuild the resampler cleanly instead of
/// failing and stalling the audio clock.
struct AudioResampler {
    in_format: format::Sample,
    in_layout: ChannelLayout,
    in_rate: u32,
    out_rate: u32,
    out_channels: usize,
    ctx: ffmpeg::software::resampling::Context,
}

fn decode_audio<T>(audio: &mut AudioInput, epoch: u32, packet: &Packet, resampler: &mut Option<AudioResampler>, shared: &Shared<T>) {
    if audio.decoder.send_packet(packet).is_err() {
        return;
    }
    let out = &shared.audio;
    let target = out.format();
    let out_layout = ChannelLayout::default(target.channels as i32);
    let out_format = format::Sample::F32(format::sample::Type::Packed);
    let mut decoded = frame::Audio::empty();
    while audio.decoder.receive_frame(&mut decoded).is_ok() {
        // A PES that carries several AAC frames stamps only the first; the rest follow it.
        let Some(pts) = decoded.timestamp().map(|ts| to_pts90k(ts, audio.time_base)).or(audio.next) else { continue };
        audio.next = Some(pts.add_ticks(decoded.samples() as i64 * Pts90k::HZ as i64 / decoded.rate().max(1) as i64));
        let in_format = decoded.format();
        let in_layout = if decoded.channel_layout().is_empty() {
            ChannelLayout::default(decoded.channels() as i32)
        } else {
            decoded.channel_layout()
        };
        let in_rate = decoded.rate();
        let needs_rebuild = resampler.as_ref().is_none_or(|r| {
            r.in_format != in_format
                || r.in_layout != in_layout
                || r.in_rate != in_rate
                || r.out_rate != target.rate
                || r.out_channels != target.channels
        });
        if needs_rebuild {
            match ffmpeg::software::resampling::Context::get(in_format, in_layout, in_rate, out_format, out_layout, target.rate) {
                Ok(ctx) => {
                    *resampler = Some(AudioResampler {
                        in_format,
                        in_layout,
                        in_rate,
                        out_rate: target.rate,
                        out_channels: target.channels,
                        ctx,
                    })
                }
                Err(e) => {
                    eprintln!("marin-media: audio resampler: {e}");
                    *resampler = None;
                    return;
                }
            }
        }
        let r = &mut resampler.as_mut().expect("resampler set above").ctx;
        let capacity = decoded.samples() * target.rate as usize / in_rate.max(1) as usize + 256;
        let mut resampled = frame::Audio::new(out_format, capacity, out_layout);
        if r.run(&decoded, &mut resampled).is_err() {
            continue;
        }
        let bytes = &resampled.data(0)[..resampled.samples() * target.channels * 4];
        let samples = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_ne_bytes(*b)).collect();
        shared.startup.mark_with(Mark::FirstAudio, format_args!("pts={}", pts.ticks()));
        out.push(Stamp { epoch, pts }, target, samples);
    }
}

/// Input video parameters the bwdif filter graph was built for. ISDB broadcasts switch
/// resolution, aspect ratio (4:3 ↔ 16:9), or color metadata at programme/CM boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DeinterlaceKey {
    width: u32,
    height: u32,
    format: format::Pixel,
    sar: (i32, i32),
    color_space: ffmpeg::color::Space,
    color_range: ffmpeg::color::Range,
}

impl DeinterlaceKey {
    fn from_frame(frame: &frame::Video) -> Self {
        let sar = frame.aspect_ratio();
        let sar = if sar.numerator() > 0 && sar.denominator() > 0 {
            (sar.numerator(), sar.denominator())
        } else {
            (1, 1)
        };
        Self {
            width: frame.width(),
            height: frame.height(),
            format: frame.format(),
            sar,
            color_space: frame.color_space(),
            color_range: frame.color_range(),
        }
    }
}

/// bwdif in send_field mode: one output frame per field, so 29.97i becomes 59.94p.
struct Deinterlacer {
    key: DeinterlaceKey,
    graph: filter::Graph,
    time_base: Rational,
}

impl Deinterlacer {
    fn new(first: &frame::Video, time_base: Rational, frame_rate: Rational) -> Result<Self, ffmpeg::Error> {
        let key = DeinterlaceKey::from_frame(first);
        let rate = if frame_rate.denominator() > 0 { frame_rate } else { Rational(0, 1) };
        let pix_fmt: ffmpeg::ffi::AVPixelFormat = key.format.into();
        let colorspace: ffmpeg::ffi::AVColorSpace = key.color_space.into();
        let range: ffmpeg::ffi::AVColorRange = key.color_range.into();
        let args = format!(
            "video_size={}x{}:pix_fmt={}:colorspace={}:range={}:time_base={}/{}:pixel_aspect={}/{}:frame_rate={}/{}",
            key.width,
            key.height,
            pix_fmt as i32,
            colorspace as i32,
            range as i32,
            time_base.numerator(),
            time_base.denominator(),
            key.sar.0,
            key.sar.1,
            rate.numerator(),
            rate.denominator(),
        );
        let mut graph = filter::Graph::new();
        graph.add(&filter::find("buffer").ok_or(ffmpeg::Error::FilterNotFound)?, "in", &args)?;
        graph.add(&filter::find("buffersink").ok_or(ffmpeg::Error::FilterNotFound)?, "out", "")?;
        graph.output("in", 0)?.input("out", 0)?.parse(DEINTERLACE)?;
        graph.validate()?;
        let time_base = graph.get("out").expect("sink added above").sink().time_base();
        Ok(Self { key, graph, time_base })
    }

    fn push(&mut self, frame: &frame::Video) -> Result<(), ffmpeg::Error> {
        self.graph.get("in").expect("source added above").source().add(frame)
    }

    fn flush(&mut self) {
        let _ = self.graph.get("in").expect("source added above").source().flush();
    }

    /// Passes each frame the filter has ready to `out`. `false` once `out` asks to stop.
    fn drain(&mut self, out: &mut impl FnMut(VideoFrame) -> bool) -> bool {
        let mut filtered = frame::Video::empty();
        while self.graph.get("out").expect("sink added above").sink().frame(&mut filtered).is_ok() {
            if let Some(frame) = to_video_frame(&filtered, self.time_base)
                && !out(frame)
            {
                return false;
            }
        }
        true
    }
}

/// Pushes one decoded video frame through `deint`, flushing and rebuilding the bwdif graph
/// whenever resolution, pixel format, aspect ratio, or color metadata changes (or if `add` fails).
/// Returns `false` only when `out` asks to stop.
fn feed_deinterlacer(
    deint: &mut Option<Deinterlacer>,
    decoded: &frame::Video,
    time_base: Rational,
    frame_rate: Rational,
    out: &mut impl FnMut(VideoFrame) -> bool,
) -> bool {
    let key = DeinterlaceKey::from_frame(decoded);
    if deint.as_ref().is_some_and(|d| d.key != key) {
        let mut old = deint.take().expect("checked above");
        old.flush();
        if !old.drain(out) {
            return false;
        }
    }
    if deint.is_none() {
        match Deinterlacer::new(decoded, time_base, frame_rate) {
            Ok(d) => *deint = Some(d),
            Err(e) => {
                eprintln!("marin-media: deinterlacer: {e}");
                return true;
            }
        }
    }
    let active = deint.as_mut().expect("deinterlacer set above");
    if let Err(e) = active.push(decoded) {
        eprintln!("marin-media: deinterlacer push: {e}; rebuilding");
        *deint = None;
        match Deinterlacer::new(decoded, time_base, frame_rate) {
            Ok(mut rebuilt) => {
                if let Err(e2) = rebuilt.push(decoded) {
                    eprintln!("marin-media: deinterlacer push after rebuild: {e2}");
                    return true;
                }
                let more = rebuilt.drain(out);
                *deint = Some(rebuilt);
                return more;
            }
            Err(e2) => {
                eprintln!("marin-media: deinterlacer rebuild: {e2}");
                return true;
            }
        }
    }
    active.drain(out)
}

/// MPEG-2 decoding followed by bwdif, one `VideoFrame` per field. Playback and
/// [`crate::decode_video`] both decode through it, so a frame decoded for capture is the frame
/// playback showed at that PTS.
pub(crate) struct FieldDecoder {
    input: VideoInput,
    deint: Option<Deinterlacer>,
    /// Pictures out of the MPEG-2 decoder so far, before deinterlacing.
    pub decoded: u64,
}

impl FieldDecoder {
    pub fn new(input: VideoInput) -> Self {
        Self { input, deint: None, decoded: 0 }
    }

    /// Decodes one packet and passes each finished frame to `out`, in presentation order. `false`
    /// once `out` asks to stop.
    pub fn decode(&mut self, packet: &Packet, out: &mut impl FnMut(VideoFrame) -> bool) -> bool {
        let _ = self.input.decoder.send_packet(packet);
        self.receive(out)
    }

    /// Switches to another video stream's decoder and resets the deinterlacer so the next
    /// keyframe rebuilds it for the new stream's size and aspect ratio.
    pub fn switch(&mut self, input: VideoInput) {
        self.input = input;
        self.deint = None;
    }

    /// Discards any buffered frames in the decoder and deinterlacer after skipping ahead in the
    /// stream, so decoding resumes cleanly from the next keyframe without mixing stale fields.
    pub fn reset(&mut self) {
        self.input.decoder.flush();
        self.deint = None;
    }

    /// Drains the decoder and the deinterlacer, then resets both, so decoding can carry on after a
    /// discontinuity without the deinterlacer pairing fields from either side of it.
    pub fn finish(&mut self, out: &mut impl FnMut(VideoFrame) -> bool) -> bool {
        let _ = self.input.decoder.send_eof();
        let more = self.receive(out);
        self.input.decoder.flush();
        let Some(mut deint) = self.deint.take() else { return more };
        deint.flush();
        more && deint.drain(out)
    }

    fn receive(&mut self, out: &mut impl FnMut(VideoFrame) -> bool) -> bool {
        let mut decoded = frame::Video::empty();
        while self.input.decoder.receive_frame(&mut decoded).is_ok() {
            self.decoded += 1;
            let ts = decoded.timestamp();
            decoded.set_pts(ts);
            if !feed_deinterlacer(&mut self.deint, &decoded, self.input.time_base, self.input.frame_rate, out) {
                return false;
            }
        }
        true
    }
}

pub(crate) struct VideoThread<T, F> {
    pub fields: FieldDecoder,
    pub present: F,
    pub shared: Arc<Shared<T>>,
}

impl<T, F: FnMut(VideoFrame) -> T> VideoThread<T, F> {
    pub fn run(self) {
        let Self { mut fields, mut present, shared } = self;
        let mut epoch = 0;
        let mut catchup_remaining = 0usize;
        while let Some(popped) = shared.packets.pop(&shared.stop, &shared.clock) {
            epoch += popped.skipped_epochs;
            if popped.skipped {
                fields.reset();
                catchup_remaining = CATCHUP_MAX_SKIP_FRAMES;
            }
            let start = Instant::now();
            // Time spent presenting and waiting for queue space, which is not decoding.
            let mut excluded = Duration::ZERO;
            let mut out = |frame| deliver(&mut present, &shared, epoch, frame, &mut catchup_remaining, &mut excluded);
            let mut bumped_epoch = false;
            let more = match popped.item {
                VideoItem::Packet { packet, .. } => fields.decode(&packet, &mut out),
                VideoItem::Discontinuity => {
                    bumped_epoch = true;
                    fields.finish(&mut out)
                }
                VideoItem::Switch(input) => {
                    fields.switch(input);
                    true
                }
            };
            if fields.decoded > 0 {
                shared.startup.mark(Mark::FirstDecoded);
            }
            let ns = start.elapsed().saturating_sub(excluded).as_nanos() as u64;
            shared.stats.decode_ns.fetch_add(ns, Ordering::Relaxed);
            if !more {
                return;
            }
            if bumped_epoch {
                epoch += 1;
            }
        }
        if !shared.stop.load(Ordering::Acquire) {
            let mut excluded = Duration::ZERO;
            fields.finish(&mut |frame| deliver(&mut present, &shared, epoch, frame, &mut catchup_remaining, &mut excluded));
        }
    }
}

/// Presents one frame and queues it for display. `false` on stop.
fn deliver<T>(
    present: &mut impl FnMut(VideoFrame) -> T,
    shared: &Shared<T>,
    epoch: u32,
    frame: VideoFrame,
    catchup_remaining: &mut usize,
    excluded: &mut Duration,
) -> bool {
    let pts = frame.pts;
    let stamp = Stamp { epoch, pts };
    shared.startup.mark_with(Mark::FirstDeinterlaced, format_args!("pts={}", pts.ticks()));

    if *catchup_remaining > 0 {
        if let Some(clock) = shared.clock.at(Instant::now())
            && stamp.lag_behind(clock).is_some_and(|lag| lag > CATCHUP_PRESENT_SLACK_TICKS)
        {
            *catchup_remaining -= 1;
            return true;
        }
        *catchup_remaining = 0;
    }

    let start = Instant::now();
    let shown = present(frame);
    let present_ns = start.elapsed().as_nanos() as u64;
    match shared.frames.push_checked(stamp, shown, &shared.stop, &shared.clock, SKIP_LAG_TICKS) {
        PushStatus::Pushed => {
            *excluded += start.elapsed();
            shared.stats.present_ns.fetch_add(present_ns, Ordering::Relaxed);
            shared.stats.frames.fetch_add(1, Ordering::Relaxed);
            true
        }
        PushStatus::DroppedStale => {
            *excluded += start.elapsed();
            *catchup_remaining = CATCHUP_MAX_SKIP_FRAMES;
            true
        }
        PushStatus::Stopped => false,
    }
}

/// Finds the video stream [`select_video`] picks, reading ahead if PAT/PMT arrives late.
fn select_video_with_prefetch(
    input: &mut format::context::Input,
    pid: Option<Pid>,
    stop: &AtomicBool,
) -> Result<(VideoInput, VecDeque<Packet>), ffmpeg::Error> {
    let mut prefetched = Prefetched::default();
    let video = match select_video(input, pid) {
        Ok(v) => v,
        Err(ffmpeg::Error::StreamNotFound) => {
            let mut found = None;
            for _ in 0..crate::MAX_INITIAL_TRACK_PACKETS {
                if stop.load(Ordering::Acquire) {
                    return Err(ffmpeg::Error::Exit);
                }
                let Some(packet) = read_packet(input) else { break };
                prefetched.push(packet);
                if let Ok(v) = select_video(input, pid) {
                    found = Some(v);
                    break;
                }
            }
            found.ok_or(ffmpeg::Error::StreamNotFound)?
        }
        Err(e) => return Err(e),
    };
    Ok((video, prefetched.into_packets()))
}

/// Decodes the video of `input` on `pid` (`None`: the first) through a [`FieldDecoder`], restarting
/// it at each jump back.
pub(crate) fn decode_video(
    mut input: format::context::Input,
    pid: Option<Pid>,
    stop: &AtomicBool,
    mut out: impl FnMut(VideoFrame) -> bool,
) -> Result<(), ffmpeg::Error> {
    let (video, mut prefetched) = match select_video_with_prefetch(&mut input, pid, stop) {
        Ok(v) => v,
        Err(ffmpeg::Error::Exit) if stop.load(Ordering::Acquire) => return Ok(()),
        Err(e) => return Err(e),
    };
    let (index, time_base) = (video.index, video.time_base);
    let mut fields = FieldDecoder::new(video);
    let mut continuity = Continuity::default();
    while !stop.load(Ordering::Acquire) {
        let Some(packet) = prefetched.pop_front().or_else(|| read_packet(&mut input)) else { break };
        if packet.stream() != index {
            continue;
        }
        if packet_time(&packet, time_base).is_some_and(|t| continuity.jumped_back(t)) && !fields.finish(&mut out) {
            return Ok(());
        }
        if !fields.decode(&packet, &mut out) {
            return Ok(());
        }
    }
    if !stop.load(Ordering::Acquire) {
        fields.finish(&mut out);
    }
    Ok(())
}

/// Decodes only the first complete picture from `input` without running bwdif, for instant scrub
/// previews starting from a keyframe offset.
pub(crate) fn decode_first_frame(
    mut input: format::context::Input,
    pid: Option<Pid>,
    stop: &AtomicBool,
) -> Result<Option<VideoFrame>, ffmpeg::Error> {
    const MAX_VIDEO_PACKETS: usize = 256;
    let (mut video, mut prefetched) = match select_video_with_prefetch(&mut input, pid, stop) {
        Ok(v) => v,
        Err(ffmpeg::Error::Exit) if stop.load(Ordering::Acquire) => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut decoded = frame::Video::empty();
    let mut seen_video = 0usize;
    while !stop.load(Ordering::Acquire) && seen_video < MAX_VIDEO_PACKETS {
        let Some(packet) = prefetched.pop_front().or_else(|| read_packet(&mut input)) else { break };
        if packet.stream() != video.index {
            continue;
        }
        seen_video += 1;
        let _ = video.decoder.send_packet(&packet);
        if let Some(frame) = receive_first_yuv420p(&mut video.decoder, &mut decoded, video.time_base) {
            return Ok(Some(frame));
        }
    }
    if stop.load(Ordering::Acquire) {
        return Ok(None);
    }
    let _ = video.decoder.send_eof();
    Ok(receive_first_yuv420p(&mut video.decoder, &mut decoded, video.time_base))
}

fn receive_first_yuv420p(
    decoder: &mut decoder::Video,
    decoded: &mut frame::Video,
    time_base: Rational,
) -> Option<VideoFrame> {
    while decoder.receive_frame(decoded).is_ok() {
        let ts = decoded.timestamp();
        decoded.set_pts(ts);
        if decoded.format() == format::Pixel::YUV420P {
            if let Some(frame) = to_video_frame(decoded, time_base) {
                return Some(frame);
            }
            continue;
        }
        if let Ok(mut scaler) = ffmpeg::software::scaling::Context::get(
            decoded.format(),
            decoded.width(),
            decoded.height(),
            format::Pixel::YUV420P,
            decoded.width(),
            decoded.height(),
            ffmpeg::software::scaling::Flags::FAST_BILINEAR,
        ) {
            let mut yuv = frame::Video::empty();
            if scaler.run(decoded, &mut yuv).is_ok() {
                yuv.set_pts(ts);
                yuv.set_color_space(decoded.color_space());
                yuv.set_color_range(decoded.color_range());
                if let Some(mut frame) = to_video_frame(&yuv, time_base) {
                    let sar = decoded.aspect_ratio();
                    if sar.numerator() > 0 && sar.denominator() > 0 {
                        frame.sar = (sar.numerator() as u32, sar.denominator() as u32);
                    }
                    return Some(frame);
                }
            }
        }
    }
    None
}

fn to_video_frame(f: &frame::Video, time_base: Rational) -> Option<VideoFrame> {
    let pts = to_pts90k(f.pts()?, time_base);
    let sar = f.aspect_ratio();
    let sar = if sar.numerator() > 0 && sar.denominator() > 0 { (sar.numerator() as u32, sar.denominator() as u32) } else { (1, 1) };
    Some(VideoFrame {
        pts,
        width: f.width(),
        height: f.height(),
        sar,
        color: color_info(f),
        planes: [0, 1, 2].map(|i| Plane { data: f.data(i).to_vec(), stride: f.stride(i) }),
    })
}

fn color_info(f: &frame::Video) -> ColorInfo {
    use ffmpeg::color::{Range, Space};
    let matrix = match f.color_space() {
        Space::BT709 => ColorMatrix::Bt709,
        Space::BT470BG | Space::SMPTE170M => ColorMatrix::Bt601,
        _ if f.height() > 576 => ColorMatrix::Bt709,
        _ => ColorMatrix::Bt601,
    };
    let range = if f.color_range() == Range::JPEG { ColorRange::Full } else { ColorRange::Limited };
    ColorInfo { matrix, range }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caption_epoch_follows_audio_across_splices() {
        let hz = Pts90k::HZ;
        // Normal playback: caption slightly ahead or behind audio stays in the same epoch.
        assert_eq!(caption_epoch(0, Some(Pts90k::new(5 * hz)), Pts90k::new(6 * hz)), 0);
        assert_eq!(caption_epoch(0, Some(Pts90k::new(5 * hz)), Pts90k::new(4 * hz)), 0);
        // Caption jumped back to the start of a loop before audio did.
        assert_eq!(caption_epoch(0, Some(Pts90k::new(11 * hz)), Pts90k::new(2 * hz)), 1);
        // Audio already jumped back to epoch 1 while a trailing caption from epoch 0 arrived.
        assert_eq!(caption_epoch(1, Some(Pts90k::new(hz)), Pts90k::new(11 * hz)), 0);
        // First caption arrives only after audio already looped to epoch 1.
        assert_eq!(caption_epoch(1, Some(Pts90k::new(2 * hz)), Pts90k::new(2 * hz)), 1);
    }

    fn make_packet(size: usize, key: bool) -> Packet {
        let mut pkt = Packet::new(size);
        if key {
            pkt.set_flags(ffmpeg::packet::Flags::KEY);
        }
        pkt
    }

    #[test]
    fn prefetching_keeps_every_packet_until_the_byte_cap_and_then_the_newest() {
        let mut few = Prefetched::default();
        (0..4000).for_each(|_| few.push(make_packet(188, false)));
        assert_eq!(few.into_packets().len(), 4000);

        let quarter = crate::MAX_PREFETCHED_BYTES / 4;
        let mut many = Prefetched::default();
        many.push(make_packet(quarter, true));
        (0..4).for_each(|_| many.push(make_packet(quarter, false)));
        let kept = many.into_packets();
        assert_eq!(kept.len(), 4);
        assert!(kept.iter().all(|p| !p.is_key()), "the oldest went first");
    }

    fn push_pkt(s: &mut Packets, epoch: u32, pts_ms: u64, size: usize, key: bool) {
        let packet = make_packet(size, key);
        s.bytes += packet.size();
        s.queue.push_back(VideoItem::Packet {
            packet,
            stamp: Some(Stamp { epoch, pts: Pts90k::new(pts_ms * 90) }),
        });
    }

    fn front_stamp(s: &Packets) -> Option<Stamp> {
        match s.queue.front() {
            Some(VideoItem::Packet { stamp, .. }) => *stamp,
            _ => None,
        }
    }

    #[test]
    fn prune_behind_is_noop_during_normal_playback() {
        let mut s = Packets::default();
        push_pkt(&mut s, 0, 10_000, 1000, true);
        push_pkt(&mut s, 0, 10_500, 1000, true);

        // Front is only 200 ms behind clock (< 500 ms threshold): nothing pruned.
        assert!(!prune_behind_locked(&mut s, Stamp { epoch: 0, pts: Pts90k::new(10_200 * 90) }));
        assert_eq!(s.queue.len(), 2);
        assert_eq!(s.bytes, 2000);
        assert!(!s.skipped);
    }

    #[test]
    fn prune_behind_skips_to_latest_keyframe_at_or_before_clock() {
        let mut s = Packets::default();
        push_pkt(&mut s, 0, 10_000, 1000, true);
        push_pkt(&mut s, 0, 10_200, 500, false);
        push_pkt(&mut s, 0, 10_500, 1000, true);
        push_pkt(&mut s, 0, 10_700, 500, false);
        push_pkt(&mut s, 0, 11_000, 1000, true);
        push_pkt(&mut s, 0, 11_200, 500, false);
        push_pkt(&mut s, 0, 11_500, 1000, true);

        // Clock is at 11.3 s: should skip straight to the 11.0 s keyframe and keep 11.0..11.5.
        assert!(prune_behind_locked(&mut s, Stamp { epoch: 0, pts: Pts90k::new(11_300 * 90) }));
        assert_eq!(front_stamp(&s), Some(Stamp { epoch: 0, pts: Pts90k::new(11_000 * 90) }));
        assert_eq!(s.queue.len(), 3);
        assert_eq!(s.bytes, 2500);
        assert!(s.skipped);
        assert_eq!(s.skipped_epochs, 0);
    }

    #[test]
    fn prune_behind_tracks_skipped_discontinuity_epochs() {
        let mut s = Packets::default();
        push_pkt(&mut s, 0, 10_000, 1000, true);
        push_pkt(&mut s, 0, 10_500, 1000, true);
        s.queue.push_back(VideoItem::Discontinuity);
        push_pkt(&mut s, 1, 1_000, 1000, true);
        push_pkt(&mut s, 1, 1_500, 1000, true);

        // Clock crossed into epoch 1 at 1.7 s: should skip epoch 0 + Discontinuity + 1.0 s.
        assert!(prune_behind_locked(&mut s, Stamp { epoch: 1, pts: Pts90k::new(1_700 * 90) }));
        assert_eq!(front_stamp(&s), Some(Stamp { epoch: 1, pts: Pts90k::new(1_500 * 90) }));
        assert_eq!(s.queue.len(), 1);
        assert_eq!(s.bytes, 1000);
        assert!(s.skipped);
        assert_eq!(s.skipped_epochs, 1);
    }

    #[test]
    fn prune_behind_skips_dead_epoch_to_first_keyframe_in_clock_epoch() {
        let mut s = Packets::default();
        push_pkt(&mut s, 0, 10_000, 1000, true);
        push_pkt(&mut s, 0, 10_500, 1000, true);
        s.queue.push_back(VideoItem::Discontinuity);
        push_pkt(&mut s, 1, 1_000, 1000, true);

        // Clock just entered epoch 1 at 0.8 s: skip dead epoch 0 straight to epoch 1's keyframe.
        assert!(prune_behind_locked(&mut s, Stamp { epoch: 1, pts: Pts90k::new(800 * 90) }));
        assert_eq!(front_stamp(&s), Some(Stamp { epoch: 1, pts: Pts90k::new(1_000 * 90) }));
        assert_eq!(s.queue.len(), 1);
        assert!(s.skipped);
        assert_eq!(s.skipped_epochs, 1);
    }

    fn make_video_frame(width: u32, height: u32, sar: (i32, i32), pts: i64) -> frame::Video {
        let mut frame = frame::Video::new(format::Pixel::YUV420P, width, height);
        for plane in 0..3 {
            frame.data_mut(plane).fill(0);
        }
        frame.set_pts(Some(pts));
        frame.set_color_space(ffmpeg::color::Space::BT709);
        frame.set_color_range(ffmpeg::color::Range::MPEG);
        // SAFETY: `frame` owns a valid allocated `AVFrame`; setting SAR metadata is safe.
        unsafe {
            (*frame.as_mut_ptr()).sample_aspect_ratio = ffmpeg::ffi::AVRational { num: sar.0, den: sar.1 };
        }
        frame
    }

    #[test]
    fn deinterlacer_rebuilds_on_resolution_and_sar_transitions() {
        ffmpeg::init().unwrap();
        let tb = Rational(1, 90_000);
        let fps = Rational(30_000, 1001);
        let mut deint: Option<Deinterlacer> = None;
        let mut emitted: Vec<(u32, u32, (u32, u32))> = Vec::new();
        let mut collect = |f: VideoFrame| {
            emitted.push((f.width, f.height, f.sar));
            true
        };

        // 1440x1080 (ISDB 16:9 HD, SAR 4:3).
        let hd0 = make_video_frame(1440, 1080, (4, 3), 0);
        let hd1 = make_video_frame(1440, 1080, (4, 3), 3003);
        assert!(feed_deinterlacer(&mut deint, &hd0, tb, fps, &mut collect));
        assert!(feed_deinterlacer(&mut deint, &hd1, tb, fps, &mut collect));
        assert_eq!(deint.as_ref().unwrap().key, DeinterlaceKey::from_frame(&hd1));

        // Transition to 720x480 (SD 16:9, SAR 32:27): flushes HD and rebuilds bwdif.
        let sd_wide0 = make_video_frame(720, 480, (32, 27), 6006);
        let sd_wide1 = make_video_frame(720, 480, (32, 27), 9009);
        assert!(feed_deinterlacer(&mut deint, &sd_wide0, tb, fps, &mut collect));
        assert_eq!(deint.as_ref().unwrap().key, DeinterlaceKey::from_frame(&sd_wide0));
        assert!(feed_deinterlacer(&mut deint, &sd_wide1, tb, fps, &mut collect));

        // Transition SAR only (720x480 16:9 -> 4:3, SAR 8:9): flushes previous and rebuilds.
        let sd_43_0 = make_video_frame(720, 480, (8, 9), 12012);
        let sd_43_1 = make_video_frame(720, 480, (8, 9), 15015);
        assert!(feed_deinterlacer(&mut deint, &sd_43_0, tb, fps, &mut collect));
        assert_eq!(deint.as_ref().unwrap().key, DeinterlaceKey::from_frame(&sd_43_0));
        assert!(feed_deinterlacer(&mut deint, &sd_43_1, tb, fps, &mut collect));

        let mut last = deint.take().unwrap();
        last.flush();
        assert!(last.drain(&mut collect));

        let hd = (1440, 1080, (4, 3));
        let wide = (720, 480, (32, 27));
        let narrow = (720, 480, (8, 9));
        let first_hd = emitted.iter().position(|&x| x == hd).expect("HD frames emitted");
        let last_hd = emitted.iter().rposition(|&x| x == hd).expect("HD frames emitted");
        let first_wide = emitted.iter().position(|&x| x == wide).expect("SD 16:9 frames emitted");
        let last_wide = emitted.iter().rposition(|&x| x == wide).expect("SD 16:9 frames emitted");
        let first_narrow = emitted.iter().position(|&x| x == narrow).expect("SD 4:3 frames emitted");
        assert!(first_hd <= last_hd && last_hd < first_wide, "HD must flush before SD 16:9: {emitted:?}");
        assert!(first_wide <= last_wide && last_wide < first_narrow, "SD 16:9 must flush before SD 4:3: {emitted:?}");
    }

    #[test]
    fn deinterlacer_transition_respects_stop_and_recovers_from_invalid_frame() {
        ffmpeg::init().unwrap();
        let tb = Rational(1, 90_000);
        let fps = Rational(30_000, 1001);
        let mut deint: Option<Deinterlacer> = None;

        // Invalid empty frame must not panic and leaves deint unset so a valid frame works next.
        let invalid = frame::Video::empty();
        assert!(feed_deinterlacer(&mut deint, &invalid, tb, fps, &mut |_| true));
        assert!(deint.is_none());

        let a0 = make_video_frame(320, 240, (1, 1), 0);
        let a1 = make_video_frame(320, 240, (1, 1), 3003);
        let b0 = make_video_frame(160, 120, (1, 1), 6006);
        assert!(feed_deinterlacer(&mut deint, &a0, tb, fps, &mut |_| true));
        assert!(feed_deinterlacer(&mut deint, &a1, tb, fps, &mut |_| true));
        // Stopping during the transition flush must return `false` immediately.
        assert!(!feed_deinterlacer(&mut deint, &b0, tb, fps, &mut |_| false));
    }
}
