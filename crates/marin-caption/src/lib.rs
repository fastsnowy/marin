//! ARIB STD-B24 closed captions: caption PES payload to a typed screen model.
//!
//! Pure decoding, no FFmpeg and no UI. The player feeds every caption PES payload of a stream to
//! one [`Decoder`] and shows each [`Caption`] at its PES PTS against the audio clock.

use std::sync::Arc;

/// Caption plane dimensions or a character box, in plane pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
        todo!()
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
pub struct Decoder {}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Decodes one PES payload (from `data_identifier` on). Returns the screens it changed, one
    /// per language whose statement it carried. Malformed input yields nothing, never a panic.
    pub fn decode(&mut self, _payload: &[u8]) -> Vec<Caption> {
        todo!()
    }

    /// The languages in the latest caption management data, in order.
    pub fn languages(&self) -> &[Language] {
        todo!()
    }
}
