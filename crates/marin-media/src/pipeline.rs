//! The demux thread (reads packets, decodes and resamples audio, queues video packets) and the
//! video thread (decodes MPEG-2, deinterlaces with bwdif, converts to `VideoFrame`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use ffmpeg_next::{self as ffmpeg, ChannelLayout, Packet, Rational, Rescale, decoder, filter, format, frame, media};
use marin_core::{ColorInfo, ColorMatrix, ColorRange, Plane, Pts90k, VideoFrame};

use crate::Shared;

/// Demux keeps reading while either decoder is short of input...
const AUDIO_AHEAD_MS: u32 = 300;
const VIDEO_AHEAD_PACKETS: usize = 30;
/// ...but never queues more compressed video than this, whatever the audio needs.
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
}

pub(crate) fn select_streams(input: &format::context::Input) -> Result<(VideoInput, AudioInput), ffmpeg::Error> {
    let v = input.streams().best(media::Type::Video).ok_or(ffmpeg::Error::StreamNotFound)?;
    let a = input.streams().best(media::Type::Audio).ok_or(ffmpeg::Error::StreamNotFound)?;
    let video = VideoInput {
        index: v.index(),
        decoder: ffmpeg::codec::Context::from_parameters(v.parameters())?.decoder().video()?,
        time_base: v.time_base(),
        frame_rate: v.avg_frame_rate(),
    };
    let audio = AudioInput {
        index: a.index(),
        decoder: ffmpeg::codec::Context::from_parameters(a.parameters())?.decoder().audio()?,
        time_base: a.time_base(),
    };
    Ok((video, audio))
}

fn to_pts90k(ts: i64, time_base: Rational) -> Pts90k {
    Pts90k::new(ts.rescale(time_base, Rational(1, Pts90k::HZ as i32)) as u64)
}

/// Compressed video packets from the demux thread to the video thread.
#[derive(Default)]
pub(crate) struct PacketQueue {
    state: Mutex<Packets>,
    changed: Condvar,
}

#[derive(Default)]
struct Packets {
    queue: VecDeque<Packet>,
    bytes: usize,
    finished: bool,
}

impl PacketQueue {
    fn push(&self, packet: Packet) {
        let mut s = self.state.lock().unwrap();
        s.bytes += packet.size();
        s.queue.push_back(packet);
        drop(s);
        self.changed.notify_all();
    }

    fn finish(&self) {
        self.state.lock().unwrap().finished = true;
        self.changed.notify_all();
    }

    /// Blocks until a packet arrives. `None` once the stream ended and the queue is empty, or on stop.
    fn pop(&self, stop: &AtomicBool) -> Option<Packet> {
        let mut s = self.state.lock().unwrap();
        loop {
            if stop.load(Ordering::Acquire) {
                return None;
            }
            if let Some(p) = s.queue.pop_front() {
                s.bytes -= p.size();
                drop(s);
                self.changed.notify_all();
                return Some(p);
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

pub(crate) fn run_demux<T>(mut input: format::context::Input, video_index: usize, mut audio: AudioInput, shared: Arc<Shared<T>>) {
    let mut resampler = None;
    let audio_low = || shared.audio.queued_ms() < AUDIO_AHEAD_MS;
    while shared.packets.wait_for_room(&shared.stop, audio_low) {
        let mut packet = Packet::empty();
        match packet.read(&mut input) {
            Ok(()) => {}
            Err(ffmpeg::Error::Eof | ffmpeg::Error::Exit) => break,
            Err(_) => continue,
        }
        if packet.stream() == video_index {
            shared.packets.push(packet);
        } else if packet.stream() == audio.index {
            decode_audio(&mut audio, &packet, &mut resampler, &shared);
        }
    }
    shared.packets.finish();
}

fn decode_audio<T>(audio: &mut AudioInput, packet: &Packet, resampler: &mut Option<ffmpeg::software::resampling::Context>, shared: &Shared<T>) {
    if audio.decoder.send_packet(packet).is_err() {
        return;
    }
    let out = &shared.audio;
    let out_layout = ChannelLayout::default(out.channels as i32);
    let out_format = format::Sample::F32(format::sample::Type::Packed);
    let mut decoded = frame::Audio::empty();
    while audio.decoder.receive_frame(&mut decoded).is_ok() {
        let Some(ts) = decoded.timestamp() else { continue };
        if resampler.is_none() {
            let layout = if decoded.channel_layout().is_empty() { ChannelLayout::default(decoded.channels() as i32) } else { decoded.channel_layout() };
            match ffmpeg::software::resampling::Context::get(decoded.format(), layout, decoded.rate(), out_format, out_layout, out.rate) {
                Ok(r) => *resampler = Some(r),
                Err(e) => {
                    eprintln!("marin-media: audio resampler: {e}");
                    return;
                }
            }
        }
        let r = resampler.as_mut().expect("resampler set above");
        let capacity = decoded.samples() * out.rate as usize / decoded.rate().max(1) as usize + 256;
        let mut resampled = frame::Audio::new(out_format, capacity, out_layout);
        if r.run(&decoded, &mut resampled).is_err() {
            continue;
        }
        let bytes = &resampled.data(0)[..resampled.samples() * out.channels * 4];
        let samples = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_ne_bytes(*b)).collect();
        out.push(to_pts90k(ts, audio.time_base), samples);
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

    fn pull(&mut self, out: &mut frame::Video) -> bool {
        self.graph.get("out").expect("sink added above").sink().frame(out).is_ok()
    }
}

pub(crate) struct VideoThread<T, F> {
    pub input: VideoInput,
    pub present: F,
    pub shared: Arc<Shared<T>>,
}

impl<T, F: FnMut(VideoFrame) -> T> VideoThread<T, F> {
    pub fn run(mut self) {
        let mut deint = None;
        while let Some(packet) = self.shared.packets.pop(&self.shared.stop) {
            let start = Instant::now();
            let _ = self.input.decoder.send_packet(&packet);
            let Some(excluded) = self.drain(&mut deint) else { return };
            let ns = start.elapsed().saturating_sub(excluded).as_nanos() as u64;
            self.shared.stats.decode_ns.fetch_add(ns, Ordering::Relaxed);
        }
        if self.shared.stop.load(Ordering::Acquire) {
            return;
        }
        let _ = self.input.decoder.send_eof();
        if self.drain(&mut deint).is_none() {
            return;
        }
        if let Some(d) = deint.as_mut() {
            d.flush();
            self.drain_filter(d);
        }
    }

    /// Decodes and deinterlaces everything the decoder holds. Returns the time spent outside
    /// decoding (presenting and waiting for queue space), or `None` on stop or a fatal error.
    fn drain(&mut self, deint: &mut Option<Deinterlacer>) -> Option<Duration> {
        let mut decoded = frame::Video::empty();
        let mut excluded = Duration::ZERO;
        while self.input.decoder.receive_frame(&mut decoded).is_ok() {
            let ts = decoded.timestamp();
            decoded.set_pts(ts);
            if deint.is_none() {
                match Deinterlacer::new(&decoded, self.input.time_base, self.input.frame_rate) {
                    Ok(d) => *deint = Some(d),
                    Err(e) => {
                        eprintln!("marin-media: deinterlacer: {e}");
                        return None;
                    }
                }
            }
            let d = deint.as_mut().expect("deinterlacer set above");
            d.push(&decoded);
            excluded += self.drain_filter(d)?;
        }
        Some(excluded)
    }

    fn drain_filter(&mut self, deint: &mut Deinterlacer) -> Option<Duration> {
        let mut filtered = frame::Video::empty();
        let mut excluded = Duration::ZERO;
        while deint.pull(&mut filtered) {
            let Some(frame) = to_video_frame(&filtered, deint.time_base) else { continue };
            let pts = frame.pts;
            let start = Instant::now();
            let shown = (self.present)(frame);
            let present_ns = start.elapsed().as_nanos() as u64;
            if !self.shared.frames.push(pts, shown, &self.shared.stop) {
                return None;
            }
            excluded += start.elapsed();
            let stats = &self.shared.stats;
            stats.present_ns.fetch_add(present_ns, Ordering::Relaxed);
            stats.frames.fetch_add(1, Ordering::Relaxed);
            self.shared.video_ready.store(true, Ordering::Release);
        }
        Some(excluded)
    }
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
