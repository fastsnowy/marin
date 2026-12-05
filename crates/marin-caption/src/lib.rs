//! ARIB STD-B24 closed captions: caption PES payload to a typed screen model.
//!
//! Pure decoding, no FFmpeg and no UI. The player feeds every caption PES payload of a stream to
//! one [`Decoder`] and shows each [`Caption`] at its PES PTS against the audio clock.

mod charset;
mod clut;
mod drcs;
mod gaiji;
mod group;
mod writer;

use std::sync::Arc;

use drcs::DrcsMap;
use group::{DataGroup, LanguageInfo};
use writer::{DEFAULT_FORMAT, Writer};

/// Caption plane dimensions or a character box, in plane pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Size {
    pub width: u16,
    pub height: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// A language listed in caption management data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Language {
    /// `language_tag` (0..=7). Statement data groups for it carry data group id `tag + 1`.
    pub tag: u8,
    /// ISO 639-2 code such as `b"jpn"`.
    pub code: [u8; 3],
}

/// A DRCS (gaiji) pattern: one alpha value per pixel, row-major, 0 transparent and 255 opaque.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Drcs {
    pub width: u8,
    pub height: u8,
    pub alpha: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Glyph {
    Char(char),
    Drcs(Arc<Drcs>),
}

/// Characters on one row that share position, size and colour, drawn left to right.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Run {
    /// Top-left of the first character cell, in plane pixels. A cell is the character box plus
    /// its spacing; the glyph is centred in it.
    pub x: u16,
    pub y: u16,
    /// Cell size: each glyph advances by `cell.width`; the background box is `cell.height` tall.
    pub cell: Size,
    /// Character box (the font size) after normal, middle or small size is applied.
    pub glyph: Size,
    pub fg: Rgba,
    /// Background box colour; alpha 0 when transparent.
    pub bg: Rgba,
    pub glyphs: Vec<Glyph>,
}

/// What one language shows on the caption plane. No runs means nothing is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Screen {
    /// The caption plane (960x540 for the usual horizontal format).
    pub plane: Size,
    pub runs: Vec<Run>,
}

impl Screen {
    /// The text, one line per row, with DRCS glyphs as U+3013 (〓). For logs and tests.
    pub fn text(&self) -> String {
        let mut runs: Vec<&Run> = self.runs.iter().collect();
        // A row is the runs that share a baseline; small text above a line is a row of its own.
        runs.sort_by_key(|r| (u32::from(r.y) + u32::from(r.cell.height), r.x));
        let mut text = String::new();
        let mut baseline = None;
        for run in runs {
            let b = u32::from(run.y) + u32::from(run.cell.height);
            if baseline.is_some_and(|prev| prev != b) {
                text.push('\n');
            }
            baseline = Some(b);
            text.extend(run.glyphs.iter().map(|g| match g {
                Glyph::Char(c) => *c,
                Glyph::Drcs(_) => charset::GETA,
            }));
        }
        text
    }
}

/// The screen one language changed to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caption {
    pub language: u8,
    pub screen: Screen,
}

/// Decodes the caption PES payloads of one stream, in order. Keeps the state that spans PES
/// packets: the languages from management data, the DRCS patterns, and each language's screen.
#[derive(Default)]
pub struct Decoder {
    languages: Vec<Language>,
    language_info: Vec<LanguageInfo>,
    /// The data group (A or B) of the management data in force.
    management_group: Option<u8>,
    drcs: DrcsMap,
    /// Per language tag.
    writers: [Option<Writer>; 8],
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Decodes one PES payload (from `data_identifier` on). Returns the screens it changed, one
    /// per language whose statement it carried. Malformed input yields nothing, never a panic.
    pub fn decode(&mut self, payload: &[u8]) -> Vec<Caption> {
        match group::parse(payload) {
            Some(DataGroup::Management {
                group,
                languages,
                units,
            }) => {
                self.manage(group, languages, units);
                Vec::new()
            }
            Some(DataGroup::Statement { language, units }) => {
                self.statement(language, units).into_iter().collect()
            }
            None => Vec::new(),
        }
    }

    /// The languages in the latest caption management data, in order.
    pub fn languages(&self) -> &[Language] {
        &self.languages
    }

    /// Management data repeats every few seconds. Only a switch between data groups A and B
    /// starts a new caption set, which drops the screens and DRCS patterns (ARIB TR-B14 4.7.1).
    fn manage(&mut self, group: u8, languages: Vec<LanguageInfo>, units: &[u8]) {
        if self.management_group.is_some_and(|g| g != group) {
            self.drcs.clear();
            self.writers = Default::default();
        }
        self.management_group = Some(group);
        self.languages = languages
            .iter()
            .map(|l| Language {
                tag: l.tag,
                code: l.code,
            })
            .collect();
        self.language_info = languages;
        for unit in group::data_units(units) {
            Self::define(&mut self.drcs, unit.parameter, unit.data);
        }
    }

    fn statement(&mut self, language: u8, units: &[u8]) -> Option<Caption> {
        let info = self.language_info.iter().find(|l| l.tag == language);
        if info.is_some_and(|l| l.tcs != 0) {
            return None;
        }
        // The management Format field is the SWF value plus one.
        let format = info.map_or(DEFAULT_FORMAT, |l| l.format.wrapping_sub(1));
        let slot = &mut self.writers[usize::from(language)];
        let writer = slot.get_or_insert_with(|| Writer::new(format));
        writer.format = format;
        for unit in group::data_units(units) {
            if unit.parameter == 0x20 {
                writer.run_unit(unit.data, &self.drcs);
            } else {
                Self::define(&mut self.drcs, unit.parameter, unit.data);
            }
        }
        Some(Caption {
            language,
            screen: writer.screen(),
        })
    }

    fn define(drcs: &mut DrcsMap, parameter: u8, data: &[u8]) {
        match parameter {
            0x30 => drcs::parse(data, false, drcs),
            0x31 => drcs::parse(data, true, drcs),
            _ => {}
        }
    }
}
