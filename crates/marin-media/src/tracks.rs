//! The elementary streams a viewer can choose between, and the choice.
//!
//! FFmpeg names each stream by index and PID but keeps the ARIB component tag to itself, so the
//! player reads the PMT with `marin-ts` as well and matches the two by PID. Tracks are listed in
//! PMT order, which on ISDB puts the main video (tag 0x00) and main audio (tag 0x10) first.

use ffmpeg_next::{codec, format, media};
use marin_caption::Language;
use marin_ts::{Pid, Pmt, StreamKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoTrack {
    pub pid: Pid,
    pub component_tag: Option<u8>,
    pub(crate) index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioTrack {
    pub pid: Pid,
    pub component_tag: Option<u8>,
    /// One AAC stream carrying two mono programmes (ISDB 二か国語 or 主/副音声). Known once a
    /// packet of the stream has been read.
    pub dual_mono: bool,
    pub(crate) index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptionTrack {
    pub pid: Pid,
    pub component_tag: Option<u8>,
    /// From the caption management data, once it has arrived.
    pub languages: Vec<Language>,
    pub(crate) index: usize,
}

/// Everything the stream offers. The player replaces it when the PMT changes, a stream turns
/// out to be dual mono, or caption management data lists other languages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tracks {
    pub video: Vec<VideoTrack>,
    pub audio: Vec<AudioTrack>,
    pub captions: Vec<CaptionTrack>,
}

/// Which programme of a dual mono stream plays. Main is what a TV starts with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DualMono {
    #[default]
    Main,
    Sub,
    Both,
}

impl DualMono {
    /// The AAC decoder's `dual_mono_mode` value. It applies only to a stream of two mono
    /// elements, so it is safe to set on every stream.
    pub(crate) fn option(self) -> &'static str {
        match self {
            DualMono::Main => "main",
            DualMono::Sub => "sub",
            DualMono::Both => "both",
        }
    }
}

/// What the viewer picked. `None` is the main track (the first in the PMT), so the default plays
/// what a TV would, and a pick whose PID left the PMT falls back to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Selection {
    pub video: Option<Pid>,
    pub audio: Option<Pid>,
    pub dual_mono: DualMono,
    pub caption: Option<Pid>,
    /// Caption `language_tag`; 0 is the first language.
    pub caption_language: u8,
}

impl CaptionTrack {
    /// Returns `pick` if it is listed (or before management data arrives), else the first listed
    /// language tag.
    pub fn language_for(&self, pick: u8) -> u8 {
        if self.languages.is_empty() || self.languages.iter().any(|l| l.tag == pick) {
            pick
        } else {
            self.languages[0].tag
        }
    }
}

impl Tracks {
    /// Lists the streams FFmpeg opened, in PMT order, with the PMT's component tags. Streams that
    /// left the current PMT are omitted (FFmpeg keeps old `AVStream` entries around).
    pub(crate) fn read(input: &format::context::Input, pmt: Option<&Pmt>, known: &Known) -> Tracks {
        let pmt_active = pmt.filter(|p| !p.streams.is_empty());
        let mut streams: Vec<_> = input
            .streams()
            .filter_map(|s| {
                let pid = Pid::new(s.id() as u16);
                let es = pmt_active.and_then(|p| p.streams.iter().position(|e| e.pid == pid).map(|i| (i, p.streams[i])));
                if pmt_active.is_some() && es.is_none() {
                    return None;
                }
                Some((
                    es.map_or(usize::MAX, |(i, _)| i),
                    s.index(),
                    pid,
                    es.and_then(|(_, e)| e.component_tag),
                    es.map(|(_, e)| e.kind),
                    s.parameters(),
                ))
            })
            .collect();
        streams.sort_by_key(|&(order, index, ..)| (order, index));
        let mut tracks = Tracks::default();
        for (_, index, pid, component_tag, kind, params) in streams {
            match params.medium() {
                media::Type::Video => tracks.video.push(VideoTrack { pid, component_tag, index }),
                media::Type::Audio => tracks.audio.push(AudioTrack { pid, component_tag, dual_mono: known.dual_mono.contains(&index), index }),
                media::Type::Subtitle if params.id() == codec::Id::ARIB_CAPTION => {
                    let languages = known.languages.iter().find(|(i, _)| *i == index).map(|(_, l)| l.clone()).unwrap_or_default();
                    tracks.captions.push(CaptionTrack { pid, component_tag, languages, index });
                }
                _ if kind == Some(StreamKind::Caption) => {
                    let languages = known.languages.iter().find(|(i, _)| *i == index).map(|(_, l)| l.clone()).unwrap_or_default();
                    tracks.captions.push(CaptionTrack { pid, component_tag, languages, index });
                }
                _ => {}
            }
        }
        tracks
    }

    pub fn video_for(&self, pick: Option<Pid>) -> Option<&VideoTrack> {
        pick.and_then(|pid| self.video.iter().find(|t| t.pid == pid)).or(self.video.first())
    }

    pub fn audio_for(&self, pick: Option<Pid>) -> Option<&AudioTrack> {
        pick.and_then(|pid| self.audio.iter().find(|t| t.pid == pid)).or(self.audio.first())
    }

    pub fn caption_for(&self, pick: Option<Pid>) -> Option<&CaptionTrack> {
        pick.and_then(|pid| self.captions.iter().find(|t| t.pid == pid)).or(self.captions.first())
    }

    /// Whether the viewer has any choice to make: multiple video tracks, multiple audio tracks,
    /// a dual-mono active audio track, or any caption stream.
    pub fn has_choices(&self, selection: Selection) -> bool {
        self.video.len() >= 2
            || self.audio.len() >= 2
            || self.audio_for(selection.audio).is_some_and(|a| a.dual_mono)
            || !self.captions.is_empty()
    }
}

/// What the demux thread learned from the packets, by stream index.
#[derive(Default)]
pub(crate) struct Known {
    pub dual_mono: Vec<usize>,
    pub languages: Vec<(usize, Vec<Language>)>,
}

impl Known {
    /// Records whether a stream is dual mono. `true` when that changed what is known.
    pub fn set_dual_mono(&mut self, index: usize, dual_mono: bool) -> bool {
        let at = self.dual_mono.iter().position(|&i| i == index);
        match (at, dual_mono) {
            (None, true) => self.dual_mono.push(index),
            (Some(at), false) => {
                self.dual_mono.swap_remove(at);
            }
            _ => return false,
        }
        true
    }

    /// Records a caption stream's languages. `true` when they changed.
    pub fn set_languages(&mut self, index: usize, languages: &[Language]) -> bool {
        match self.languages.iter_mut().find(|(i, _)| *i == index) {
            Some((_, known)) if known == languages => false,
            Some((_, known)) => {
                *known = languages.to_vec();
                true
            }
            None => {
                self.languages.push((index, languages.to_vec()));
                true
            }
        }
    }
}

/// Whether an AAC packet is dual mono: an ADTS header with channel configuration 0, which ISDB
/// uses for two single channel elements without a program config element (ARIB STD-B32).
/// `None` when the packet does not start with an ADTS header.
pub(crate) fn adts_dual_mono(data: &[u8]) -> Option<bool> {
    let [0xFF, b1, b2, b3, ..] = *data else { return None };
    (b1 & 0xF6 == 0xF0).then_some(((b2 & 0x01) << 2 | b3 >> 6) == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adts_channel_configuration_zero_is_dual_mono() {
        // MPEG-4 AAC LC, 48 kHz; channel configuration 2 (stereo) then 0.
        assert_eq!(adts_dual_mono(&[0xFF, 0xF1, 0x4C, 0x80, 0x2E, 0x7F, 0xFC]), Some(false));
        assert_eq!(adts_dual_mono(&[0xFF, 0xF1, 0x4C, 0x00, 0x2E, 0x7F, 0xFC]), Some(true));
        // Channel configuration 6 (5.1) sets the bit in the third byte.
        assert_eq!(adts_dual_mono(&[0xFF, 0xF1, 0x4D, 0x80, 0x2E, 0x7F, 0xFC]), Some(false));
        assert_eq!(adts_dual_mono(&[0x47, 0x40, 0x11, 0x10]), None);
        assert_eq!(adts_dual_mono(&[0xFF]), None);
    }

    #[test]
    fn known_reports_only_changes() {
        let mut k = Known::default();
        assert!(!k.set_dual_mono(2, false));
        assert!(k.set_dual_mono(2, true));
        assert!(!k.set_dual_mono(2, true));
        assert!(k.set_dual_mono(2, false));
        let jpn = Language { tag: 0, code: *b"jpn" };
        assert!(k.set_languages(4, &[jpn]));
        assert!(!k.set_languages(4, &[jpn]));
        assert!(k.set_languages(4, &[jpn, Language { tag: 1, code: *b"eng" }]));
    }

    #[test]
    fn has_choices_is_false_for_plain_single_track_streams() {
        let mut tracks = Tracks {
            video: vec![VideoTrack { pid: Pid::new(0x100), component_tag: Some(0x00), index: 0 }],
            audio: vec![AudioTrack { pid: Pid::new(0x102), component_tag: Some(0x10), dual_mono: false, index: 1 }],
            captions: vec![],
        };
        let sel = Selection::default();
        assert!(!tracks.has_choices(sel));

        tracks.audio[0].dual_mono = true;
        assert!(tracks.has_choices(sel));
        tracks.audio[0].dual_mono = false;

        tracks.video.push(VideoTrack { pid: Pid::new(0x101), component_tag: Some(0x01), index: 2 });
        assert!(tracks.has_choices(sel));
        tracks.video.pop();

        tracks.captions.push(CaptionTrack {
            pid: Pid::new(0x130),
            component_tag: Some(0x30),
            languages: vec![Language { tag: 1, code: *b"eng" }],
            index: 3,
        });
        assert!(tracks.has_choices(sel));
        assert_eq!(tracks.captions[0].language_for(0), 1);
        assert_eq!(tracks.captions[0].language_for(1), 1);
    }
}
