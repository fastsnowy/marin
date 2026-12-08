//! Single-line text editing state: cursor, selection, deletion and IME composition, plus the
//! mask and newline-escape helpers text fields display through.

use std::ops::Range;

/// Pure text editing state so cursor, selection, deletion, and IME logic can
/// be thoroughly unit-tested headless.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextBuffer {
    pub text: String,
    /// Selected byte range (`start <= end`, always on UTF-8 char boundaries).
    pub selected: Range<usize>,
    /// When `true`, the active cursor is at `selected.start` and the anchor is at `selected.end`.
    pub reversed: bool,
    /// IME composition range in UTF-8 bytes.
    pub marked: Option<Range<usize>>,
}

impl TextBuffer {
    pub fn new(text: String) -> Self {
        let len = text.len();
        Self { text, selected: len..len, reversed: false, marked: None }
    }

    pub fn query(&self) -> &str {
        match &self.marked {
            Some(m) if m.end == self.text.len() => &self.text[..m.start],
            _ => &self.text,
        }
    }

    pub fn cursor(&self) -> usize {
        if self.reversed { self.selected.start } else { self.selected.end }
    }

    pub fn anchor(&self) -> usize {
        if self.reversed { self.selected.end } else { self.selected.start }
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selected.clone()]
    }

    pub fn clamp_boundary(&self, byte_idx: usize) -> usize {
        let mut i = byte_idx.min(self.text.len());
        while i > 0 && !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    pub fn prev_char_boundary(&self, byte_idx: usize) -> usize {
        let i = self.clamp_boundary(byte_idx);
        if i == 0 {
            return 0;
        }
        self.text[..i].char_indices().next_back().map_or(0, |(idx, _)| idx)
    }

    pub fn next_char_boundary(&self, byte_idx: usize) -> usize {
        let i = self.clamp_boundary(byte_idx);
        if i >= self.text.len() {
            return self.text.len();
        }
        self.text[i..].chars().next().map_or(self.text.len(), |c| i + c.len_utf8())
    }

    pub fn set_text(&mut self, text: String) {
        let len = text.len();
        self.text = text;
        self.selected = len..len;
        self.reversed = false;
        self.marked = None;
    }

    pub fn move_to(&mut self, offset: usize) {
        let i = self.clamp_boundary(offset);
        self.selected = i..i;
        self.reversed = false;
    }

    pub fn select_to(&mut self, offset: usize) {
        let anchor = self.anchor();
        let target = self.clamp_boundary(offset);
        if target < anchor {
            self.selected = target..anchor;
            self.reversed = true;
        } else {
            self.selected = anchor..target;
            self.reversed = false;
        }
    }

    pub fn select_all(&mut self) {
        self.marked = None;
        self.selected = 0..self.text.len();
        self.reversed = false;
    }

    pub fn select_word_at(&mut self, offset: usize) {
        self.marked = None;
        if self.text.is_empty() {
            self.move_to(0);
            return;
        }
        let i = self.clamp_boundary(offset);
        // Pick the character under the click, falling back to the previous character at end-of-line.
        let (char_start, ch) = if i < self.text.len() {
            (i, self.text[i..].chars().next().unwrap())
        } else {
            self.text.char_indices().next_back().unwrap()
        };
        let kind = char_class(ch);
        let mut start = char_start;
        for (idx, c) in self.text[..char_start].char_indices().rev() {
            if char_class(c) == kind {
                start = idx;
            } else {
                break;
            }
        }
        let mut end = char_start + ch.len_utf8();
        for (rel, c) in self.text[end..].char_indices() {
            if char_class(c) == kind {
                end = char_start + ch.len_utf8() + rel + c.len_utf8();
            } else {
                break;
            }
        }
        self.selected = start..end;
        self.reversed = false;
    }

    pub fn move_left(&mut self) {
        if !self.selected.is_empty() {
            self.move_to(self.selected.start);
        } else {
            let prev = self.prev_char_boundary(self.cursor());
            self.move_to(prev);
        }
    }

    pub fn move_right(&mut self) {
        if !self.selected.is_empty() {
            self.move_to(self.selected.end);
        } else {
            let next = self.next_char_boundary(self.cursor());
            self.move_to(next);
        }
    }

    pub fn select_left(&mut self) {
        let prev = self.prev_char_boundary(self.cursor());
        self.select_to(prev);
    }

    pub fn select_right(&mut self) {
        let next = self.next_char_boundary(self.cursor());
        self.select_to(next);
    }

    pub fn backspace(&mut self) -> bool {
        if self.marked.is_some() {
            return false;
        }
        if !self.selected.is_empty() {
            let start = self.selected.start;
            self.text.replace_range(self.selected.clone(), "");
            self.move_to(start);
            return true;
        }
        let cur = self.cursor();
        if cur == 0 {
            return false;
        }
        let prev = self.prev_char_boundary(cur);
        self.text.replace_range(prev..cur, "");
        self.move_to(prev);
        true
    }

    pub fn delete(&mut self) -> bool {
        if self.marked.is_some() {
            return false;
        }
        if !self.selected.is_empty() {
            let start = self.selected.start;
            self.text.replace_range(self.selected.clone(), "");
            self.move_to(start);
            return true;
        }
        let cur = self.cursor();
        if cur >= self.text.len() {
            return false;
        }
        let next = self.next_char_boundary(cur);
        self.text.replace_range(cur..next, "");
        self.move_to(cur);
        true
    }

    pub fn replace_range(&mut self, range: Range<usize>, replacement: &str) {
        let start = self.clamp_boundary(range.start);
        let end = self.clamp_boundary(range.end).max(start);
        self.text.replace_range(start..end, replacement);
        let new_cursor = start + replacement.len();
        self.selected = new_cursor..new_cursor;
        self.reversed = false;
        self.marked = None;
    }

    pub fn replace_and_mark(&mut self, range: Range<usize>, replacement: &str, new_selected_rel_utf16: Option<Range<usize>>) {
        let start = self.clamp_boundary(range.start);
        let end = self.clamp_boundary(range.end).max(start);
        self.text.replace_range(start..end, replacement);
        let marked_end = start + replacement.len();
        self.marked = (!replacement.is_empty()).then_some(start..marked_end);
        self.selected = match new_selected_rel_utf16 {
            Some(rel) => {
                let s = start + offset_of_utf16(replacement, rel.start);
                let e = start + offset_of_utf16(replacement, rel.end);
                s.min(e)..s.max(e)
            }
            None => marked_end..marked_end,
        };
        self.reversed = false;
    }

    pub fn insert_at_selection(&mut self, text: &str) {
        let range = self.marked.clone().unwrap_or_else(|| self.selected.clone());
        self.replace_range(range, text);
    }

    pub fn append(&mut self, suffix: &str) {
        if let Some(m) = self.marked.take() {
            self.text.replace_range(m.clone(), "");
            self.move_to(m.start);
        }
        self.text.push_str(suffix);
        self.move_to(self.text.len());
    }

    pub fn utf16_of(&self, offset: usize) -> usize {
        self.text[..self.clamp_boundary(offset)].encode_utf16().count()
    }

    pub fn offset_of_utf16(&self, offset: usize) -> usize {
        offset_of_utf16(&self.text, offset)
    }

    pub fn range_of_utf16(&self, r: &Range<usize>) -> Range<usize> {
        let a = self.offset_of_utf16(r.start);
        let b = self.offset_of_utf16(r.end);
        a.min(b)..a.max(b)
    }

    /// The range an IME edit replaces: the explicit range, else the active composition, else the
    /// current selection/cursor.
    pub fn target(&self, range_utf16: Option<Range<usize>>) -> Range<usize> {
        range_utf16
            .map(|r| self.range_of_utf16(&r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selected.clone())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Whitespace,
    Word,
    Other,
}

fn char_class(c: char) -> CharClass {
    if c.is_whitespace() {
        CharClass::Whitespace
    } else if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else {
        CharClass::Other
    }
}

fn offset_of_utf16(s: &str, offset: usize) -> usize {
    let mut utf16 = 0;
    for (i, c) in s.char_indices() {
        if utf16 >= offset {
            return i;
        }
        utf16 += c.len_utf16();
    }
    s.len()
}

/// One mask character per character of `text`, each as many UTF-8 bytes as the character it
/// hides, so byte offsets into the text are offsets into the mask too.
pub fn mask_text(text: &str) -> String {
    text.chars()
        .map(|c| match c.len_utf8() {
            2 => "\u{b7}".to_owned(),
            3 => "\u{2022}".to_owned(),
            n => "*".repeat(n),
        })
        .collect()
}

/// Writes line breaks as `\n` and backslashes as `\\`, so multi-line text fits a one-line field.
pub fn escape_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.replace("\r\n", "\n").chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out
}

/// The inverse of [`escape_newlines`]. A backslash before anything else stays as it is.
pub fn unescape_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('\\', Some('n')) => {
                chars.next();
                out.push('\n');
            }
            ('\\', Some('\\')) => {
                chars.next();
                out.push('\\');
            }
            (c, _) => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_keep_byte_offsets_and_newline_escapes_round_trip() {
        for text in ["", "hunter2", "パスワード", "a·b", "x😀y"] {
            assert_eq!(mask_text(text).len(), text.len(), "{text}");
            assert!(!mask_text(text).contains(|c: char| c.is_alphanumeric()));
        }
        assert_eq!(mask_text("ab"), "**");
        for text in ["", "one", "a\nb", "back\\slash\n\\n", "日本\n語"] {
            assert_eq!(unescape_newlines(&escape_newlines(text)), text, "{text:?}");
            assert!(!escape_newlines(text).contains('\n'));
        }
        assert_eq!(escape_newlines("a\r\nb"), "a\\nb");
        assert_eq!(unescape_newlines("C:\\tmp"), "C:\\tmp");
    }

    #[test]
    fn selection_navigation_and_replacement_handle_multibyte_japanese() {
        let mut b = TextBuffer::new("あいうえお".into());
        assert_eq!(b.cursor(), "あいうえお".len());

        // Shift+Left twice selects "えお".
        b.select_left();
        b.select_left();
        assert_eq!(b.selected_text(), "えお");
        assert!(b.reversed);

        // Replacing selection substitutes only the selected range and collapses cursor after it.
        b.insert_at_selection("ABC");
        assert_eq!(b.text, "あいうABC");
        assert!(b.selected.is_empty());
        assert_eq!(b.cursor(), b.text.len());

        // SelectAll + Backspace clears everything.
        b.select_all();
        assert_eq!(b.selected_text(), "あいうABC");
        assert!(b.backspace());
        assert_eq!(b.text, "");
        assert_eq!(b.cursor(), 0);
    }

    #[test]
    fn left_and_right_collapse_selection_to_edges_and_delete_works() {
        let mut b = TextBuffer::new("http://localhost:40772".into());
        b.move_to(7); // after "http://"
        b.select_to(16); // "localhost"
        assert_eq!(b.selected_text(), "localhost");

        // Left collapses to start of selection.
        b.move_left();
        assert_eq!(b.selected, 7..7);

        // Delete removes character ahead of cursor.
        assert!(b.delete());
        assert_eq!(b.text, "http://ocalhost:40772");

        // Select forward and collapse right.
        b.select_right();
        b.select_right();
        assert_eq!(b.selected_text(), "oc");
        b.move_right();
        assert_eq!(b.selected, 9..9);
    }

    #[test]
    fn double_click_selects_word_and_ime_replaces_selection() {
        let mut b = TextBuffer::new("http://localhost:40772".into());
        b.select_word_at(10); // inside "localhost"
        assert_eq!(b.selected_text(), "localhost");

        // IME composition starts over the selected word.
        let target = b.target(None);
        b.replace_and_mark(target, "にほん", None);
        assert_eq!(b.text, "http://にほん:40772");
        assert_eq!(b.marked, Some(7..7 + "にほん".len()));

        // Committing the composition replaces the marked range and clears `marked`.
        let target = b.target(None);
        b.replace_range(target, "日本");
        assert_eq!(b.text, "http://日本:40772");
        assert_eq!(b.marked, None);
        assert_eq!(b.selected, 7 + "日本".len()..7 + "日本".len());
    }
}
