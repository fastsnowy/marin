//! The 8-unit code interpreter (ARIB STD-B24 Volume 1 Part 2 Chapter 7, Part 3 Chapter 8): runs
//! statement bodies against one language's screen.
//!
//! Parsed and ignored: flashing (FLC), conceal (CDC), polarity (POL), writing mode (WMM),
//! highlighting (HLC), underline (STL/SPL), half colours, ornaments and the other CSI controls
//! that do not move or size characters, macro definitions, TIME (the screen shows the state at the
//! end of the statement, not the steps a WAIT would pace) and DEL (which advances nothing).
//!
//! Positions are kept along the two writing directions, so one set of motions serves both kinds of
//! format: `along` the characters of a line, and `across` from line to line. Horizontal lines run
//! left to right and follow each other downwards; vertical ones run top to bottom and follow each
//! other from right to left.

use crate::charset::{self, CodeSet, DEFAULT_MACROS, GETA};
use crate::clut::CLUT;
use crate::drcs::DrcsMap;
use crate::{Glyph, Rgba, Run, Screen, Size};

/// The writing format before management data says otherwise: 960x540 horizontal.
pub(crate) const DEFAULT_FORMAT: u8 = 7;
/// Bounds the screen of a stream that writes and never clears.
const MAX_CELLS: usize = 4096;
const WHITE: usize = 7;
const TRANSPARENT: usize = 8;

/// Character size, as horizontal and vertical multiples of half the character box.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Scale(i32, i32);

impl Scale {
    const NORMAL: Scale = Scale(2, 2);
    const MIDDLE: Scale = Scale(1, 2);
    const SMALL: Scale = Scale(1, 1);
}

/// One written character.
struct Cell {
    /// Active position it was written at, and how far it advanced.
    along: i32,
    across: i32,
    advance: i32,
    vertical: bool,
    /// Top-left of the cell and its size, on the plane.
    x: i32,
    y: i32,
    cell: (i32, i32),
    glyph_size: (i32, i32),
    fg: Rgba,
    bg: Rgba,
    glyph: Glyph,
}

pub(crate) struct Writer {
    /// The format management data gave; CS returns to it.
    pub format: u8,
    plane: Size,
    vertical: bool,
    /// Display area: SDP origin and SDF size.
    area: (i32, i32, i32, i32),
    /// SSM character box.
    char_box: (i32, i32),
    /// SHS and SVS spacing: between the characters of a line, and between lines.
    spacing: (i32, i32),
    /// Active position, along and across the lines. ARIB puts it at the lower left of a character
    /// cell in horizontal writing and at the centre of its top edge in vertical writing.
    pos: Option<(i32, i32)>,
    sets: [CodeSet; 4],
    gl: usize,
    gr: usize,
    palette: usize,
    fg: Rgba,
    bg: Rgba,
    scale: Scale,
    repeat: Option<u8>,
    cells: Vec<Cell>,
}

impl Writer {
    pub fn new(format: u8) -> Self {
        let mut w = Writer {
            format,
            plane: Size {
                width: 0,
                height: 0,
            },
            vertical: false,
            area: (0, 0, 0, 0),
            char_box: (0, 0),
            spacing: (0, 0),
            pos: None,
            sets: [CodeSet::Kanji; 4],
            gl: 0,
            gr: 0,
            palette: 0,
            fg: CLUT[WHITE],
            bg: CLUT[TRANSPARENT],
            scale: Scale::NORMAL,
            repeat: None,
            cells: Vec::new(),
        };
        w.set_format(format);
        w
    }

    /// Runs one statement body data unit. Each starts from the initial code sets and character
    /// state; the screen, position and layout carry over. Stops at the first malformed control.
    pub fn run_unit(&mut self, body: &[u8], drcs: &DrcsMap) {
        self.reset_coding();
        self.run(body, drcs, false);
    }

    pub fn screen(&self) -> Screen {
        let mut runs: Vec<Run> = Vec::new();
        let mut prev: Option<&Cell> = None;
        for c in &self.cells {
            let joins = prev.is_some_and(|p| {
                !c.vertical
                    && p.x + p.cell.0 == c.x
                    && p.y + p.cell.1 == c.y + c.cell.1
                    && (p.cell, p.glyph_size, p.fg, p.bg) == (c.cell, c.glyph_size, c.fg, c.bg)
            });
            match runs.last_mut() {
                Some(run) if joins => run.glyphs.push(c.glyph.clone()),
                _ => runs.push(Run {
                    x: px(c.x),
                    y: px(c.y),
                    cell: size(c.cell),
                    glyph: size(c.glyph_size),
                    fg: c.fg,
                    bg: c.bg,
                    glyphs: vec![c.glyph.clone()],
                }),
            }
            prev = Some(c);
        }
        Screen {
            plane: self.plane,
            runs,
        }
    }

    fn run(&mut self, body: &[u8], drcs: &DrcsMap, in_macro: bool) {
        let mut r = body.iter().copied();
        while let Some(b) = r.next() {
            if self.step(b, &mut r, drcs, in_macro).is_none() {
                return;
            }
        }
    }

    fn step(
        &mut self,
        b: u8,
        r: &mut impl Iterator<Item = u8>,
        drcs: &DrcsMap,
        in_macro: bool,
    ) -> Option<()> {
        match b {
            0x21..=0x7E => self.graphic(self.sets[self.gl], b, r, drcs, in_macro)?,
            0xA1..=0xFE => self.graphic(self.sets[self.gr], b & 0x7F, r, drcs, in_macro)?,
            0x20 => self.write(Glyph::Char(if self.scale == Scale::MIDDLE {
                ' '
            } else {
                '\u{3000}'
            })),
            // APB, APF, APD, APU, CS, APR
            0x08 => self.back(),
            0x09 => self.advance(),
            0x0A => self.down(),
            0x0B => self.up(),
            0x0C => self.clear(),
            0x0D => self.newline(),
            // LS1, LS0
            0x0E => self.gl = 1,
            0x0F => self.gl = 0,
            // PAPF
            0x16 => (0..r.next()? & 0x3F).for_each(|_| self.advance()),
            // SS2, SS3
            0x19 => self.graphic(self.sets[2], r.next()? & 0x7F, r, drcs, in_macro)?,
            0x1D => self.graphic(self.sets[3], r.next()? & 0x7F, r, drcs, in_macro)?,
            0x1B => self.escape(r)?,
            // APS
            0x1C => {
                let line = i32::from(r.next()? & 0x3F);
                let column = i32::from(r.next()? & 0x3F);
                let (along, across) = self.first_pos();
                self.pos = Some((
                    along + column * self.advance_len(),
                    across + line * self.line_len(),
                ));
            }
            // BKF..WHF
            0x80..=0x87 => self.fg = CLUT[self.palette * 16 + usize::from(b - 0x80)],
            // SSZ, MSZ, NSZ, SZX
            0x88 => self.scale = Scale::SMALL,
            0x89 => self.scale = Scale::MIDDLE,
            0x8A => self.scale = Scale::NORMAL,
            0x8B => match r.next()? {
                0x41 => self.scale = Scale(2, 4),
                0x44 => self.scale = Scale(4, 2),
                0x45 => self.scale = Scale(4, 4),
                _ => {}
            },
            0x90 => self.colour(r)?,
            // FLC, POL, WMM, HLC
            0x91 | 0x93 | 0x94 | 0x97 => {
                r.next()?;
            }
            // CDC
            0x92 => {
                if r.next()? == 0x20 {
                    r.next()?;
                }
            }
            // MACRO: a definition runs to MACRO 04/15.
            0x95 => {
                if matches!(r.next()?, 0x40 | 0x41) {
                    let mut prev = 0;
                    for b in r.by_ref() {
                        if (prev, b) == (0x95, 0x4F) {
                            return Some(());
                        }
                        prev = b;
                    }
                    return None;
                }
            }
            // RPC
            0x98 => self.repeat = Some(r.next()? & 0x3F),
            0x9B => self.csi(r)?,
            // TIME
            0x9D => match r.next()? {
                0x20 | 0x28 => {
                    r.next()?;
                }
                0x29 => while !matches!(r.next()?, 0x40..=0x43) {},
                _ => return None,
            },
            // NUL, BEL, CAN, RS, US, DEL, SPL, STL and unassigned codes.
            _ => {}
        }
        Some(())
    }

    fn graphic(
        &mut self,
        set: CodeSet,
        b1: u8,
        r: &mut impl Iterator<Item = u8>,
        drcs: &DrcsMap,
        in_macro: bool,
    ) -> Option<()> {
        let code = |b: u8| (0x21..=0x7E).contains(&b).then_some(b);
        let b1 = code(b1)?;
        let b2 = if set.bytes() == 2 {
            code(r.next()? & 0x7F)?
        } else {
            0
        };
        match set {
            CodeSet::Macro => {
                if let 0x60..=0x6F = b1
                    && !in_macro
                {
                    self.run(DEFAULT_MACROS[usize::from(b1 & 0x0F)], drcs, true);
                }
            }
            CodeSet::Drcs(n) => {
                let code = if n == 0 {
                    u16::from_be_bytes([b1, b2])
                } else {
                    u16::from(b1)
                };
                let glyph = drcs
                    .get(&(n, code))
                    .map_or(Glyph::Char(GETA), |d| Glyph::Drcs(d.clone()));
                self.write(glyph);
            }
            _ => match charset::character(set, b1, b2) {
                Some(c) => self.write(Glyph::Char(c)),
                None => self.advance(),
            },
        }
        Some(())
    }

    fn escape(&mut self, r: &mut impl Iterator<Item = u8>) -> Option<()> {
        let b = r.next()?;
        match b {
            // LS2, LS3, LS1R, LS2R, LS3R
            0x6E => self.gl = 2,
            0x6F => self.gl = 3,
            0x7E => self.gr = 1,
            0x7D => self.gr = 2,
            0x7C => self.gr = 3,
            // Designate a 1-byte set to G0..G3.
            0x28..=0x2B => {
                let set = match r.next()? {
                    0x20 => CodeSet::drcs(r.next()?, false),
                    f => CodeSet::graphic(f, false),
                };
                if let Some(set) = set {
                    self.sets[usize::from(b - 0x28)] = set;
                }
            }
            // Designate a 2-byte set: ESC 02/4 F to G0, ESC 02/4 02/8..02/11 F to G0..G3.
            0x24 => {
                let mut f = r.next()?;
                let mut g = 0;
                if let 0x28..=0x2B = f {
                    g = usize::from(f - 0x28);
                    f = r.next()?;
                }
                let set = match f {
                    0x20 => CodeSet::drcs(r.next()?, true),
                    f => CodeSet::graphic(f, true),
                };
                if let Some(set) = set {
                    self.sets[g] = set;
                }
            }
            _ => {}
        }
        Some(())
    }

    fn colour(&mut self, r: &mut impl Iterator<Item = u8>) -> Option<()> {
        let p = r.next()?;
        let index = self.palette * 16 + usize::from(p & 0x0F);
        match p {
            0x20 => {
                let palette = usize::from(r.next()? & 0x0F);
                if palette < 8 {
                    self.palette = palette;
                }
            }
            0x40..=0x4F => self.fg = CLUT[index],
            0x50..=0x5F => self.bg = CLUT[index],
            // Half foreground and background colours, for anti-aliasing a renderer does itself.
            0x60..=0x7F => {}
            _ => return None,
        }
        Some(())
    }

    /// CSI P1 ; P2 ... 02/0 F. Only the controls that move or size characters take effect.
    fn csi(&mut self, r: &mut impl Iterator<Item = u8>) -> Option<()> {
        let mut p = [0i32; 4];
        let mut n = 0;
        loop {
            match r.next()? {
                d @ 0x30..=0x39 => {
                    if let Some(v) = p.get_mut(n) {
                        *v = (*v * 10 + i32::from(d - 0x30)).min(0xFFFF);
                    }
                }
                0x3B => n += 1,
                0x20 => break,
                _ => return None,
            }
        }
        match r.next()? {
            // SWF
            0x53 => self.set_format(u8::try_from(p[0]).unwrap_or(DEFAULT_FORMAT)),
            // SDF, SDP
            0x56 => (self.area.2, self.area.3) = (p[0], p[1]),
            0x5F => (self.area.0, self.area.1) = (p[0], p[1]),
            // SSM, SHS, SVS
            0x57 => self.char_box = (p[0], p[1]),
            0x58 => self.spacing.0 = p[0],
            0x59 => self.spacing.1 = p[0],
            // ACPS
            0x61 => {
                self.pos = Some(if self.vertical {
                    (p[1], i32::from(self.plane.width) - p[0])
                } else {
                    (p[0], p[1])
                });
            }
            _ => {}
        }
        Some(())
    }

    fn reset_coding(&mut self) {
        self.sets = [
            CodeSet::Kanji,
            CodeSet::Alphanumeric,
            CodeSet::Hiragana,
            CodeSet::Macro,
        ];
        (self.gl, self.gr) = (0, 2);
        self.palette = 0;
        self.fg = CLUT[WHITE];
        self.bg = CLUT[TRANSPARENT];
        self.scale = Scale::NORMAL;
        self.repeat = None;
    }

    /// SWF: the plane, display area, character box and spacing of a writing format, and the
    /// initialization that comes with it.
    fn set_format(&mut self, format: u8) {
        let (width, height, char_space, line_space) = match format {
            5 => (1920, 1080, 4, 24),
            6 => (1920, 1080, 12, 24),
            8 => (960, 540, 12, 24),
            9 => (720, 480, 4, 16),
            10 => (720, 480, 8, 24),
            _ => (960, 540, 4, 24),
        };
        self.plane = Size { width, height };
        self.vertical = matches!(format, 6 | 8 | 10);
        self.area = (0, 0, i32::from(width), i32::from(height));
        self.char_box = (36, 36);
        self.spacing = (char_space, line_space);
        self.pos = None;
        self.reset_coding();
    }

    /// CS: an empty screen in the management data's format.
    fn clear(&mut self) {
        self.cells.clear();
        self.set_format(self.format);
    }

    /// Cell size on the plane: character box plus spacing, scaled.
    fn cell(&self) -> (i32, i32) {
        let Scale(h, v) = self.scale;
        let (char_space, line_space) = self.spacing;
        let (h_space, v_space) = if self.vertical {
            (line_space, char_space)
        } else {
            (char_space, line_space)
        };
        (
            (self.char_box.0 + h_space) * h / 2,
            (self.char_box.1 + v_space) * v / 2,
        )
    }

    /// Cell size along a line: what one character advances.
    fn advance_len(&self) -> i32 {
        let (w, h) = self.cell();
        if self.vertical { h } else { w }
    }

    /// Cell size across lines: what one line takes.
    fn line_len(&self) -> i32 {
        let (w, h) = self.cell();
        if self.vertical { w } else { h }
    }

    /// From a line's leading edge to its active position: the bottom of a horizontal line, the
    /// centre of a vertical one.
    fn line_lead(&self) -> i32 {
        if self.vertical {
            self.line_len() / 2
        } else {
            self.line_len()
        }
    }

    /// Start and end of the display area along a line.
    fn along_area(&self) -> (i32, i32) {
        let (x, y, w, h) = self.area;
        if self.vertical {
            (y, y + h)
        } else {
            (x, x + w)
        }
    }

    /// Start and end of the display area across lines. Vertical lines count from the right edge
    /// of the plane.
    fn across_area(&self) -> (i32, i32) {
        let (x, y, w, h) = self.area;
        if self.vertical {
            let right = i32::from(self.plane.width) - (x + w);
            (right, right + w)
        } else {
            (y, y + h)
        }
    }

    fn first_pos(&self) -> (i32, i32) {
        (self.along_area().0, self.across_area().0 + self.line_lead())
    }

    fn pos(&self) -> (i32, i32) {
        self.pos.unwrap_or(self.first_pos())
    }

    /// The position the next character goes to: past the end of the line it moves to the next.
    fn wrapped(&self) -> (i32, i32) {
        let (along, across) = self.pos();
        let (start, end) = self.along_area();
        if along + self.advance_len() > end && along > start {
            (start, self.line_after(across))
        } else {
            (along, across)
        }
    }

    fn write(&mut self, glyph: Glyph) {
        let times = match self.repeat.take() {
            None => 1,
            // RPC 04/0 repeats to the end of the line.
            Some(0) => {
                let left = self.along_area().1 - self.wrapped().0;
                (left / self.advance_len().max(1)).clamp(1, 255)
            }
            Some(n) => i32::from(n),
        };
        for _ in 0..times {
            self.put(glyph.clone());
        }
    }

    fn put(&mut self, glyph: Glyph) {
        let cell = self.cell();
        let advance = self.advance_len();
        let Scale(h, v) = self.scale;
        let (along, across) = self.wrapped();
        let (x, y) = if self.vertical {
            let centre = i32::from(self.plane.width) - across;
            (centre - (cell.0 - self.line_lead()), along)
        } else {
            (along, across - cell.1)
        };
        // A character written over another on the same line replaces it.
        self.cells.retain(|c| {
            (c.vertical, c.across) != (self.vertical, across)
                || c.along + c.advance <= along
                || along + advance <= c.along
        });
        if self.cells.len() >= MAX_CELLS {
            self.cells.remove(0);
        }
        self.cells.push(Cell {
            along,
            across,
            advance,
            vertical: self.vertical,
            x,
            y,
            cell,
            glyph_size: (self.char_box.0 * h / 2, self.char_box.1 * v / 2),
            fg: self.fg,
            bg: self.bg,
            glyph,
        });
        self.pos = Some((along + advance, across));
    }

    fn advance(&mut self) {
        let (along, across) = self.wrapped();
        self.pos = Some((along + self.advance_len(), across));
    }

    fn back(&mut self) {
        let step = self.advance_len();
        let (mut along, mut across) = self.pos();
        let (start, end) = self.along_area();
        along -= step;
        if along < start {
            along = end - step;
            across = self.line_before(across);
        }
        self.pos = Some((along, across));
    }

    fn down(&mut self) {
        let (along, across) = self.pos();
        self.pos = Some((along, self.line_after(across)));
    }

    fn up(&mut self) {
        let (along, across) = self.pos();
        self.pos = Some((along, self.line_before(across)));
    }

    fn newline(&mut self) {
        let (_, across) = self.pos();
        self.pos = Some((self.along_area().0, self.line_after(across)));
    }

    /// The next line; past the display area it wraps to the first line.
    fn line_after(&self, across: i32) -> i32 {
        let (line, lead) = (self.line_len(), self.line_lead());
        let (start, end) = self.across_area();
        if across + line + (line - lead) > end {
            start + lead
        } else {
            across + line
        }
    }

    /// The previous line; before the display area it wraps to the last line.
    fn line_before(&self, across: i32) -> i32 {
        let (line, lead) = (self.line_len(), self.line_lead());
        let (start, end) = self.across_area();
        if across - line < start + lead {
            end - (line - lead)
        } else {
            across - line
        }
    }
}

fn px(v: i32) -> u16 {
    v.clamp(0, i32::from(u16::MAX)) as u16
}

fn size((w, h): (i32, i32)) -> Size {
    Size {
        width: px(w),
        height: px(h),
    }
}
