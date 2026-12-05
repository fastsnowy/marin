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
use crate::sync::{Continuity, Stamp};
use crate::tracks::{DualMono, Known, Selection, Tracks, adts_dual_mono};
use crate::{PmtWatch, Shared};

/// Demux reads ahead until audio has this much queued and video this many packets.
const AUDIO_AHEAD_MS: u32 = 300;
const VIDEO_AHEAD_PACKETS: usize = 30;
/// Hard cap on queued compressed video, reached only when audio stays short.
const MAX_VIDEO_BYTES: usize = 64 << 20;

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

pub(crate) fn select_video(input: &format::context::Input) -> Result<VideoInput, ffmpeg::Error> {
    let index = first_stream(input, media::Type::Video)?.index();
    open_video(input, index)
}

fn to_pts90k(ts: i64, time_base: Rational) -> Pts90k {
    Pts90k::new(ts.rescale(time_base, Rational(1, Pts90k::HZ as i32)) as u64)
}

/// The decode timestamp of a packet, for spotting discontinuities.
fn packet_time(packet: &Packet, time_base: Rational) -> Option<Pts90k> {
    packet.dts().or(packet.pts()).map(|ts| to_pts90k(ts, time_base))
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
    Packet(Packet),
    /// The stream's timestamps jumped back: finish the frames before it and start a new epoch.
    Discontinuity,
    /// Switch to another video track; the next item is its keyframe.
    Switch(VideoInput),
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
}

impl PacketQueue {
    fn push(&self, item: VideoItem) {
        let mut s = self.state.lock().unwrap();
        if let VideoItem::Packet(p) = &item {
            s.bytes += p.size();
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
    fn pop(&self, stop: &AtomicBool) -> Option<VideoItem> {
        let mut s = self.state.lock().unwrap();
        loop {
            if stop.load(Ordering::Acquire) {
                return None;
            }
            if let Some(item) = s.queue.pop_front() {
                if let VideoItem::Packet(p) = &item {
                    s.bytes -= p.size();
                }
                drop(s);
                self.changed.notify_all();
                return Some(item);
            }
            if s.finished {
                return None;
            }
            s = self.changed.wait(s).unwrap();
        }
    }

    /// Blocks while both decoders have enough input. Returns `false` on stop.
    fn wait_for_room(&self, stop: &AtomicBool, audio_low: impl Fn() -> bool) -> bool {
        let mut s = self.state.lock().unwrap();
        loop {
            if stop.load(Ordering::Acquire) {
                return false;
            }
            let video_low = s.queue.len() < VIDEO_AHEAD_PACKETS;
            if (video_low || audio_low()) && s.bytes < MAX_VIDEO_BYTES {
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

struct DemuxState {
    tracks: Tracks,
    known: Known,
    pmt_version: u64,
    stream_count: usize,
    selection: Selection,
    selection_gen: u64,
    active_video: (usize, Rational),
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
        audio: &mut AudioInput,
        resampler: &mut Option<AudioResampler>,
        audio_continuity: &mut Continuity,
    ) {
        if let Some(v) = self.tracks.video_for(self.selection.video) {
            if v.index == self.active_video.0 {
                self.pending_video = None;
            } else {
                self.pending_video = Some(v.index);
            }
        }
        if let Some(a) = self.tracks.audio_for(self.selection.audio)
            && (a.index != audio.index || self.selection.dual_mono != self.active_dual_mono)
        {
            match open_audio(input, a.index, self.selection.dual_mono) {
                Ok(next) => {
                    *audio = next;
                    self.active_dual_mono = self.selection.dual_mono;
                    *resampler = None;
                    *audio_continuity = Continuity::default();
                }
                Err(e) => eprintln!("marin-media: audio switch: {e}"),
            }
        }
    }
}

/// Places a caption PTS in the epoch matching the audio stream's position: if a splice or loop
/// jumped back on one stream before the other, adjusts by one epoch so the caption lands on the
/// side of the jump its PTS belongs to.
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
    video: (usize, Rational),
    mut audio: AudioInput,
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
    let mut audio_epoch = 0;
    let audio_low = || shared.audio.queued_ms() < AUDIO_AHEAD_MS;
    while shared.packets.wait_for_room(&shared.stop, audio_low) {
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

        let stream_index = packet.stream();
        if state.pending_video == Some(stream_index) && packet.is_key() {
            match open_video(&input, stream_index) {
                Ok(v) => {
                    state.active_video = (v.index, v.time_base);
                    state.pending_video = None;
                    video_continuity = Continuity::default();
                    if let Some(t) = packet_time(&packet, v.time_base) {
                        video_continuity.jumped_back(t);
                    }
                    shared.packets.push(VideoItem::Switch(v));
                    shared.packets.push(VideoItem::Packet(packet));
                }
                Err(e) => eprintln!("marin-media: video switch: {e}"),
            }
            continue;
        }

        if stream_index == state.active_video.0 {
            let pts = packet.pts().map_or(0, |t| to_pts90k(t, state.active_video.1).ticks());
            shared.startup.mark_with(Mark::FirstVideoPacket, format_args!("pts={pts}"));
            if packet.is_key() {
                shared.startup.mark_with(Mark::FirstKeyframe, format_args!("pts={pts}"));
            }
            if packet_time(&packet, state.active_video.1).is_some_and(|t| video_continuity.jumped_back(t)) {
                shared.packets.push(VideoItem::Discontinuity);
            }
            shared.packets.push(VideoItem::Packet(packet));
        } else if state.tracks.audio.iter().any(|a| a.index == stream_index) {
            if let Some(dm) = packet.data().and_then(adts_dual_mono)
                && state.known.set_dual_mono(stream_index, dm)
            {
                state.refresh_tracks(&input, &pmt, &shared, true);
            }
            if stream_index == audio.index {
                if packet_time(&packet, audio.time_base).is_some_and(|t| audio_continuity.jumped_back(t)) {
                    audio.decoder.flush();
                    audio.next = None;
                    audio_epoch += 1;
                }
                decode_audio(&mut audio, audio_epoch, &packet, &mut resampler, &shared);
            }
        } else if let Some((pid, tb, dec)) = state.captions.get_mut(&stream_index) {
            let Some(data) = packet.data() else { continue };
            let (pid, tb) = (*pid, *tb);
            let decoded = dec.decode(data);
            let langs_changed = state.known.set_languages(stream_index, dec.languages());
            if !decoded.is_empty()
                && let Some(pts) = packet.pts().or(packet.dts()).map(|ts| to_pts90k(ts, tb)).or(audio_continuity.last())
            {
                let epoch = caption_epoch(audio_epoch, audio_continuity.last(), pts);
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
    ctx: ffmpeg::software::resampling::Context,
}

fn decode_audio<T>(audio: &mut AudioInput, epoch: u32, packet: &Packet, resampler: &mut Option<AudioResampler>, shared: &Shared<T>) {
    if audio.decoder.send_packet(packet).is_err() {
        return;
    }
    let out = &shared.audio;
    let out_layout = ChannelLayout::default(out.channels as i32);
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
        let needs_rebuild = resampler
            .as_ref()
            .is_none_or(|r| r.in_format != in_format || r.in_layout != in_layout || r.in_rate != in_rate);
        if needs_rebuild {
            match ffmpeg::software::resampling::Context::get(in_format, in_layout, in_rate, out_format, out_layout, out.rate) {
                Ok(ctx) => *resampler = Some(AudioResampler { in_format, in_layout, in_rate, ctx }),
                Err(e) => {
                    eprintln!("marin-media: audio resampler: {e}");
                    *resampler = None;
                    return;
                }
            }
        }
        let r = &mut resampler.as_mut().expect("resampler set above").ctx;
        let capacity = decoded.samples() * out.rate as usize / in_rate.max(1) as usize + 256;
        let mut resampled = frame::Audio::new(out_format, capacity, out_layout);
        if r.run(&decoded, &mut resampled).is_err() {
            continue;
        }
        let bytes = &resampled.data(0)[..resampled.samples() * out.channels * 4];
        let samples = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_ne_bytes(*b)).collect();
        shared.startup.mark_with(Mark::FirstAudio, format_args!("pts={}", pts.ticks()));
        out.push(Stamp { epoch, pts }, samples);
    }
}

/// bwdif in send_field mode: one output frame per field, so 29.97i becomes 59.94p.
struct Deinterlacer {
    graph: filter::Graph,
    time_base: Rational,
}

impl Deinterlacer {
    fn new(first: &frame::Video, time_base: Rational, frame_rate: Rational) -> Result<Self, ffmpeg::Error> {
        let sar = first.aspect_ratio();
        let sar = if sar.numerator() > 0 && sar.denominator() > 0 { sar } else { Rational(1, 1) };
        let rate = if frame_rate.denominator() > 0 { frame_rate } else { Rational(0, 1) };
        let pix_fmt: ffmpeg::ffi::AVPixelFormat = first.format().into();
        let colorspace: ffmpeg::ffi::AVColorSpace = first.color_space().into();
        let range: ffmpeg::ffi::AVColorRange = first.color_range().into();
        let args = format!(
            "video_size={}x{}:pix_fmt={}:colorspace={}:range={}:time_base={}/{}:pixel_aspect={}/{}:frame_rate={}/{}",
            first.width(),
            first.height(),
            pix_fmt as i32,
            colorspace as i32,
            range as i32,
            time_base.numerator(),
            time_base.denominator(),
            sar.numerator(),
            sar.denominator(),
            rate.numerator(),
            rate.denominator(),
        );
        let mut graph = filter::Graph::new();
        graph.add(&filter::find("buffer").ok_or(ffmpeg::Error::FilterNotFound)?, "in", &args)?;
        graph.add(&filter::find("buffersink").ok_or(ffmpeg::Error::FilterNotFound)?, "out", "")?;
        graph.output("in", 0)?.input("out", 0)?.parse(DEINTERLACE)?;
        graph.validate()?;
        let time_base = graph.get("out").expect("sink added above").sink().time_base();
        Ok(Self { graph, time_base })
    }

    fn push(&mut self, frame: &frame::Video) {
        let _ = self.graph.get("in").expect("source added above").source().add(frame);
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
    /// once `out` asks to stop or the deinterlacer cannot be built.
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
            if self.deint.is_none() {
                match Deinterlacer::new(&decoded, self.input.time_base, self.input.frame_rate) {
                    Ok(d) => self.deint = Some(d),
                    Err(e) => {
                        eprintln!("marin-media: deinterlacer: {e}");
                        return false;
                    }
                }
            }
            let deint = self.deint.as_mut().expect("deinterlacer set above");
            deint.push(&decoded);
            if !deint.drain(out) {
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
        while let Some(item) = shared.packets.pop(&shared.stop) {
            let start = Instant::now();
            // Time spent presenting and waiting for queue space, which is not decoding.
            let mut excluded = Duration::ZERO;
            let mut out = |frame| deliver(&mut present, &shared, epoch, frame, &mut excluded);
            let mut bumped_epoch = false;
            let more = match item {
                VideoItem::Packet(packet) => fields.decode(&packet, &mut out),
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
            fields.finish(&mut |frame| deliver(&mut present, &shared, epoch, frame, &mut excluded));
        }
    }
}

/// Presents one frame and queues it for display. `false` on stop.
fn deliver<T>(present: &mut impl FnMut(VideoFrame) -> T, shared: &Shared<T>, epoch: u32, frame: VideoFrame, excluded: &mut Duration) -> bool {
    let pts = frame.pts;
    shared.startup.mark_with(Mark::FirstDeinterlaced, format_args!("pts={}", pts.ticks()));
    let start = Instant::now();
    let shown = present(frame);
    let present_ns = start.elapsed().as_nanos() as u64;
    if !shared.frames.push(Stamp { epoch, pts }, shown, &shared.stop) {
        return false;
    }
    *excluded += start.elapsed();
    shared.stats.present_ns.fetch_add(present_ns, Ordering::Relaxed);
    shared.stats.frames.fetch_add(1, Ordering::Relaxed);
    true
}

/// Decodes the video of `input` through a [`FieldDecoder`], restarting it at each jump back.
pub(crate) fn decode_video(mut input: format::context::Input, mut out: impl FnMut(VideoFrame) -> bool) -> Result<(), ffmpeg::Error> {
    let mut prefetched = VecDeque::new();
    let video = match select_video(&input) {
        Ok(v) => v,
        Err(ffmpeg::Error::StreamNotFound) => {
            let mut found = None;
            for _ in 0..crate::MAX_INITIAL_TRACK_PACKETS {
                let Some(packet) = read_packet(&mut input) else { break };
                if prefetched.len() == crate::MAX_PREFETCHED_PACKETS {
                    prefetched.pop_front();
                }
                prefetched.push_back(packet);
                if let Ok(v) = select_video(&input) {
                    found = Some(v);
                    break;
                }
            }
            found.ok_or(ffmpeg::Error::StreamNotFound)?
        }
        Err(e) => return Err(e),
    };
    let (index, time_base) = (video.index, video.time_base);
    let mut fields = FieldDecoder::new(video);
    let mut continuity = Continuity::default();
    while let Some(packet) = prefetched.pop_front().or_else(|| read_packet(&mut input)) {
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
    fields.finish(&mut out);
    Ok(())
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
}
