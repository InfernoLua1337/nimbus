//! Desktop text input editing state, key/hotkey handling, and render slicing.
//!
//! Provides UTF-8 safe cursor navigation, Shift-selection, `Ctrl+A`/`C`/`X`/`V`,
//! `Ctrl+Backspace`/`Ctrl+Delete` word deletion, `Home`/`End`, and per-field
//! state storage via [`TextEditBank`].

/// Focused text input identifier for keyboard typing, navigation, clipboard hotkeys, and Enter commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ActiveTextField {
    #[default]
    None,
    Search,
    AuthToken,
    ProxyUrl,
    RelayUrl,
    NewPlaylistTitle,
    LikesFilter,
    PlaylistFilter,
    CommentDraft,
    ImportUrl,
    ImportName,
    CommandPalette,
    LyricsManualQuery,
    WaveBlockTag,
    JamCode,
    JamServerUrl,
    ThemeKeyInput,
}

/// Cursor and selection state for a single text input buffer.
///
/// Both `cursor` and `anchor` are UTF-8 byte offsets and are always clamped to
/// valid character boundaries before mutating or slicing a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextInputState {
    /// Current caret byte offset within the text buffer.
    pub cursor: usize,
    /// Optional selection anchor byte offset (set when a selection is active).
    pub anchor: Option<usize>,
}

impl TextInputState {
    /// Creates a new state with the caret positioned at the end of `buf`.
    #[inline]
    #[must_use]
    pub const fn at_end(buf: &str) -> Self {
        Self {
            cursor: buf.len(),
            anchor: None,
        }
    }

    /// Clamps `cursor` and `anchor` to valid UTF-8 character boundaries of `buf`.
    /// Clears `anchor` if the selection collapses to empty.
    #[inline]
    pub fn clamp(&mut self, buf: &str) {
        self.cursor = clamp_char_boundary(buf, self.cursor);
        if let Some(a) = self.anchor {
            let ca = clamp_char_boundary(buf, a);
            self.anchor = if ca == self.cursor { None } else { Some(ca) };
        }
    }

    /// Moves the caret to the end of `buf` and clears any active selection.
    #[inline]
    pub fn move_to_end(&mut self, buf: &str) {
        self.cursor = buf.len();
        self.anchor = None;
    }

    /// Selects the entire buffer (clears `anchor` if `buf` is empty).
    #[inline]
    pub fn select_all(&mut self, buf: &str) {
        self.cursor = buf.len();
        self.anchor = if buf.is_empty() { None } else { Some(0) };
    }

    /// Returns the ordered `(start, end)` byte range of the active selection against `buf`,
    /// or `None` if there is no non-empty selection.
    #[inline]
    #[must_use]
    pub fn selection_range(&self, buf: &str) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        let a = clamp_char_boundary(buf, anchor);
        let c = clamp_char_boundary(buf, self.cursor);
        if a == c {
            None
        } else if a < c {
            Some((a, c))
        } else {
            Some((c, a))
        }
    }

    /// Returns the currently selected slice of `buf`, if any.
    #[inline]
    #[must_use]
    pub fn selected_text<'a>(&self, buf: &'a str) -> Option<&'a str> {
        let (start, end) = self.selection_range(buf)?;
        Some(&buf[start..end])
    }
}

/// Per-field bank of [`TextInputState`] values for every [`ActiveTextField`].
#[derive(Debug, Clone, Default)]
pub struct TextEditBank {
    states: [TextInputState; 16],
}

impl TextEditBank {
    /// Creates a new bank with all fields initialized to offset `0`.
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the state slot index for a non-`None` field.
    #[inline]
    const fn slot_index(field: ActiveTextField) -> Option<usize> {
        match field {
            ActiveTextField::None => None,
            ActiveTextField::Search => Some(0),
            ActiveTextField::AuthToken => Some(1),
            ActiveTextField::ProxyUrl => Some(2),
            ActiveTextField::RelayUrl => Some(3),
            ActiveTextField::NewPlaylistTitle => Some(4),
            ActiveTextField::LikesFilter => Some(5),
            ActiveTextField::PlaylistFilter => Some(6),
            ActiveTextField::CommentDraft => Some(7),
            ActiveTextField::ImportUrl => Some(8),
            ActiveTextField::ImportName => Some(9),
            ActiveTextField::CommandPalette => Some(10),
            ActiveTextField::LyricsManualQuery => Some(11),
            ActiveTextField::WaveBlockTag => Some(12),
            ActiveTextField::JamCode => Some(13),
            ActiveTextField::JamServerUrl => Some(14),
            ActiveTextField::ThemeKeyInput => Some(15),
        }
    }

    /// Returns a shared reference to the state for `field`, or `None` for [`ActiveTextField::None`].
    #[inline]
    #[must_use]
    pub fn get(&self, field: ActiveTextField) -> Option<&TextInputState> {
        Self::slot_index(field).map(|i| &self.states[i])
    }

    /// Returns a mutable reference to the state for `field`, or `None` for [`ActiveTextField::None`].
    #[inline]
    #[must_use]
    pub fn get_mut(&mut self, field: ActiveTextField) -> Option<&mut TextInputState> {
        Self::slot_index(field).map(|i| &mut self.states[i])
    }

    /// Resets `field` with caret at the end of `buf` and no selection.
    pub fn focus_at_end(&mut self, field: ActiveTextField, buf: &str) {
        if let Some(st) = self.get_mut(field) {
            st.move_to_end(buf);
        }
    }

    /// Resets `field` with the entire `buf` selected.
    pub fn focus_select_all(&mut self, field: ActiveTextField, buf: &str) {
        if let Some(st) = self.get_mut(field) {
            st.select_all(buf);
        }
    }
}

/// Outcome returned by [`apply_key_with_state`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextKeyOutcome {
    /// `true` if the buffer string contents were modified.
    pub changed: bool,
    /// `true` if cursor or selection state changed (triggers caret/highlight repaint).
    pub selection_changed: bool,
    /// Text to write to the system clipboard (populated by `Ctrl+C` and `Ctrl+X`).
    pub copy_text: Option<String>,
}

/// Structured slices of a text buffer for rendering selection highlights and a caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderParts<'a> {
    /// Substring before the active selection (or before the caret when no selection is active).
    pub before_sel: &'a str,
    /// Currently selected substring (empty when no selection is active).
    pub selected: &'a str,
    /// Substring after the active selection (or after the caret when no selection is active).
    pub after_sel: &'a str,
    /// Clamped caret UTF-8 byte offset within the full buffer.
    pub caret_pos: usize,
}

/// Returns [`RenderParts`] for rendering `text` with `state`'s selection and caret.
#[must_use]
pub fn render_parts<'a>(text: &'a str, state: &TextInputState) -> RenderParts<'a> {
    let caret_pos = clamp_char_boundary(text, state.cursor);
    if let Some((start, end)) = state.selection_range(text) {
        RenderParts {
            before_sel: &text[..start],
            selected: &text[start..end],
            after_sel: &text[end..],
            caret_pos,
        }
    } else {
        RenderParts {
            before_sel: &text[..caret_pos],
            selected: "",
            after_sel: &text[caret_pos..],
            caret_pos,
        }
    }
}

/// Clamps `idx` down to the nearest valid UTF-8 character boundary within `s`.
#[inline]
#[must_use]
pub fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[inline]
fn prev_char_boundary(s: &str, pos: usize) -> usize {
    let pos = clamp_char_boundary(s, pos);
    if pos == 0 {
        return 0;
    }
    s[..pos]
        .char_indices()
        .next_back()
        .map_or(0, |(idx, _)| idx)
}

#[inline]
fn next_char_boundary(s: &str, pos: usize) -> usize {
    let pos = clamp_char_boundary(s, pos);
    if pos >= s.len() {
        return s.len();
    }
    s[pos..]
        .chars()
        .next()
        .map_or(s.len(), |ch| pos + ch.len_utf8())
}

#[inline]
fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Returns the byte offset of the start of the previous word before `pos`.
/// Skips trailing whitespace, then consumes either contiguous word chars or
/// contiguous punctuation chars.
fn prev_word_boundary(s: &str, pos: usize) -> usize {
    let pos = clamp_char_boundary(s, pos);
    let mut iter = s[..pos].char_indices().rev().peekable();

    // 1. Skip whitespace immediately before the caret.
    while let Some(&(_, ch)) = iter.peek() {
        if ch.is_whitespace() {
            iter.next();
        } else {
            break;
        }
    }

    let Some((last_idx, last_ch)) = iter.next() else {
        return 0;
    };
    let mut boundary = last_idx;
    let target_is_word = is_word_char(last_ch);

    // 2. Consume contiguous chars of the same class (word vs punctuation).
    for (idx, ch) in iter {
        if ch.is_whitespace() || is_word_char(ch) != target_is_word {
            break;
        }
        boundary = idx;
    }
    boundary
}

/// Returns the byte offset of the end of the next word after `pos`.
/// Skips leading whitespace, then consumes either contiguous word chars or
/// contiguous punctuation chars.
fn next_word_boundary(s: &str, pos: usize) -> usize {
    let pos = clamp_char_boundary(s, pos);
    let mut iter = s[pos..].char_indices().peekable();

    // 1. Skip whitespace immediately after the caret.
    while let Some(&(_, ch)) = iter.peek() {
        if ch.is_whitespace() {
            iter.next();
        } else {
            break;
        }
    }

    let Some((first_rel, first_ch)) = iter.next() else {
        return s.len();
    };
    let mut end = pos + first_rel + first_ch.len_utf8();
    let target_is_word = is_word_char(first_ch);

    // 2. Consume contiguous chars of the same class (word vs punctuation).
    for (rel, ch) in iter {
        if ch.is_whitespace() || is_word_char(ch) != target_is_word {
            break;
        }
        end = pos + rel + ch.len_utf8();
    }
    end
}

fn delete_selection(buf: &mut String, state: &mut TextInputState) -> bool {
    if let Some((start, end)) = state.selection_range(buf) {
        buf.drain(start..end);
        state.cursor = start;
        state.anchor = None;
        true
    } else {
        false
    }
}

fn insert_at_cursor(buf: &mut String, state: &mut TextInputState, text: &str) -> bool {
    let deleted = delete_selection(buf, state);
    if text.is_empty() {
        return deleted;
    }
    let pos = clamp_char_boundary(buf, state.cursor);
    buf.insert_str(pos, text);
    state.cursor = pos + text.len();
    state.anchor = None;
    true
}

fn move_caret(buf: &str, state: &mut TextInputState, new_cursor: usize, extend: bool) -> bool {
    let old = *state;
    let clamped_new = clamp_char_boundary(buf, new_cursor);
    if extend {
        let anchor = state.anchor.map_or(old.cursor, |a| clamp_char_boundary(buf, a));
        state.cursor = clamped_new;
        state.anchor = if anchor == clamped_new {
            None
        } else {
            Some(anchor)
        };
    } else {
        state.cursor = clamped_new;
        state.anchor = None;
    }
    *state != old
}

fn sanitize_paste(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch == '\r' || ch == '\n' {
            out.push(' ');
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

/// Applies a single GPUI keystroke with full cursor, selection, clipboard, and word-editing support.
pub fn apply_key_with_state(
    buf: &mut String,
    state: &mut TextInputState,
    key: &str,
    key_char: Option<&str>,
    ctrl: bool,
    shift: bool,
    clipboard_text: Option<&str>,
) -> TextKeyOutcome {
    state.clamp(buf);
    let mut outcome = TextKeyOutcome::default();

    if ctrl {
        if key.eq_ignore_ascii_case("a") {
            let old = *state;
            state.select_all(buf);
            outcome.selection_changed = *state != old;
            return outcome;
        }
        if key.eq_ignore_ascii_case("c") {
            outcome.copy_text = state.selected_text(buf).map(str::to_owned);
            return outcome;
        }
        if key.eq_ignore_ascii_case("x") {
            if let Some(sel) = state.selected_text(buf) {
                outcome.copy_text = Some(sel.to_owned());
                outcome.changed = delete_selection(buf, state);
                outcome.selection_changed = outcome.changed;
            }
            return outcome;
        }
        if key.eq_ignore_ascii_case("v") {
            if let Some(paste) = clipboard_text {
                let clean = sanitize_paste(paste);
                let old = *state;
                outcome.changed = insert_at_cursor(buf, state, &clean);
                outcome.selection_changed = outcome.changed || *state != old;
            }
            return outcome;
        }
        if key.eq_ignore_ascii_case("backspace") {
            if delete_selection(buf, state) {
                outcome.changed = true;
                outcome.selection_changed = true;
            } else if state.cursor > 0 {
                let start = prev_word_boundary(buf, state.cursor);
                if start < state.cursor {
                    buf.drain(start..state.cursor);
                    state.cursor = start;
                    state.anchor = None;
                    outcome.changed = true;
                    outcome.selection_changed = true;
                }
            }
            return outcome;
        }
        if key.eq_ignore_ascii_case("delete") {
            if delete_selection(buf, state) {
                outcome.changed = true;
                outcome.selection_changed = true;
            } else if state.cursor < buf.len() {
                let end = next_word_boundary(buf, state.cursor);
                if end > state.cursor {
                    buf.drain(state.cursor..end);
                    state.anchor = None;
                    outcome.changed = true;
                    outcome.selection_changed = true;
                }
            }
            return outcome;
        }
        if key.eq_ignore_ascii_case("left") {
            let target = prev_word_boundary(buf, state.cursor);
            outcome.selection_changed = move_caret(buf, state, target, shift);
            return outcome;
        }
        if key.eq_ignore_ascii_case("right") {
            let target = next_word_boundary(buf, state.cursor);
            outcome.selection_changed = move_caret(buf, state, target, shift);
            return outcome;
        }
        if key.eq_ignore_ascii_case("home") {
            outcome.selection_changed = move_caret(buf, state, 0, shift);
            return outcome;
        }
        if key.eq_ignore_ascii_case("end") {
            outcome.selection_changed = move_caret(buf, state, buf.len(), shift);
            return outcome;
        }
        return outcome;
    }

    if key.eq_ignore_ascii_case("backspace") {
        if delete_selection(buf, state) {
            outcome.changed = true;
            outcome.selection_changed = true;
        } else if state.cursor > 0 {
            let start = prev_char_boundary(buf, state.cursor);
            buf.drain(start..state.cursor);
            state.cursor = start;
            state.anchor = None;
            outcome.changed = true;
            outcome.selection_changed = true;
        }
        return outcome;
    }

    if key.eq_ignore_ascii_case("delete") {
        if delete_selection(buf, state) {
            outcome.changed = true;
            outcome.selection_changed = true;
        } else if state.cursor < buf.len() {
            let end = next_char_boundary(buf, state.cursor);
            buf.drain(state.cursor..end);
            state.anchor = None;
            outcome.changed = true;
            outcome.selection_changed = true;
        }
        return outcome;
    }

    if key.eq_ignore_ascii_case("left") {
        if !shift && let Some((start, _)) = state.selection_range(buf) {
            state.cursor = start;
            state.anchor = None;
            outcome.selection_changed = true;
        } else {
            let target = prev_char_boundary(buf, state.cursor);
            outcome.selection_changed = move_caret(buf, state, target, shift);
        }
        return outcome;
    }

    if key.eq_ignore_ascii_case("right") {
        if !shift && let Some((_, end)) = state.selection_range(buf) {
            state.cursor = end;
            state.anchor = None;
            outcome.selection_changed = true;
        } else {
            let target = next_char_boundary(buf, state.cursor);
            outcome.selection_changed = move_caret(buf, state, target, shift);
        }
        return outcome;
    }

    if key.eq_ignore_ascii_case("home") {
        outcome.selection_changed = move_caret(buf, state, 0, shift);
        return outcome;
    }

    if key.eq_ignore_ascii_case("end") {
        outcome.selection_changed = move_caret(buf, state, buf.len(), shift);
        return outcome;
    }

    if key.eq_ignore_ascii_case("space") {
        outcome.changed = insert_at_cursor(buf, state, " ");
        outcome.selection_changed = outcome.changed;
        return outcome;
    }

    if let Some(ch) = key_char
        && !ch.is_empty()
        && !ch.chars().all(char::is_control)
    {
        let clean: String = ch.chars().filter(|c| !c.is_control()).collect();
        if !clean.is_empty() {
            outcome.changed = insert_at_cursor(buf, state, &clean);
            outcome.selection_changed = outcome.changed;
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split_for_render<'a>(text: &'a str, state: &TextInputState) -> (&'a str, &'a str, &'a str) {
        let parts = render_parts(text, state);
        (parts.before_sel, parts.selected, parts.after_sel)
    }

    fn apply_key_to_buffer(
        buf: &mut String,
        key: &str,
        key_char: Option<&str>,
        ctrl: bool,
        clipboard_text: Option<&str>,
    ) -> bool {
        let mut state = TextInputState::at_end(buf);
        apply_key_with_state(buf, &mut state, key, key_char, ctrl, false, clipboard_text).changed
    }

    #[test]
    fn text_input_typing_backspace_and_paste() {
        let mut s = String::new();
        assert!(apply_key_to_buffer(&mut s, "a", Some("a"), false, None));
        assert!(apply_key_to_buffer(&mut s, "space", Some(" "), false, None));
        assert!(apply_key_to_buffer(
            &mut s,
            "v",
            None,
            true,
            Some("socks5://127.0.0.1:1080\n")
        ));
        assert_eq!(s, "a socks5://127.0.0.1:1080 ");
        assert!(apply_key_to_buffer(&mut s, "backspace", None, false, None));
        assert_eq!(s, "a socks5://127.0.0.1:1080");
    }

    #[test]
    fn cyrillic_and_emoji_utf8_safety() {
        let mut s = String::new();
        let mut st = TextInputState::default();
        for ch in ["П", "р", "и", "в", "е", "т", " ", "🎵", "!", "a"] {
            let out = apply_key_with_state(&mut s, &mut st, ch, Some(ch), false, false, None);
            assert!(out.changed);
        }
        assert_eq!(s, "Привет 🎵!a");

        // Move left 2 chars (past 'a' and '!')
        apply_key_with_state(&mut s, &mut st, "left", None, false, false, None);
        apply_key_with_state(&mut s, &mut st, "left", None, false, false, None);
        assert_eq!(split_for_render(&s, &st), ("Привет 🎵", "", "!a"));

        // Backspace removes the 4-byte emoji cleanly
        let out = apply_key_with_state(&mut s, &mut st, "backspace", None, false, false, None);
        assert!(out.changed);
        assert_eq!(s, "Привет !a");
        assert_eq!(split_for_render(&s, &st), ("Привет ", "", "!a"));

        // Delete removes '!'
        let out = apply_key_with_state(&mut s, &mut st, "delete", None, false, false, None);
        assert!(out.changed);
        assert_eq!(s, "Привет a");

        // Stale non-boundary offset clamps safely
        st.cursor = 1; // inside 'П' (2 bytes)
        st.anchor = Some(3); // inside 'р' (2 bytes)
        assert_eq!(split_for_render(&s, &st), ("", "П", "ривет a"));
    }

    #[test]
    fn ctrl_a_render_slices_copy_cut_and_paste_replace() {
        let mut s = String::from("Привет world");
        let mut st = TextInputState::at_end(&s);

        // Ctrl+A selects everything
        let out = apply_key_with_state(&mut s, &mut st, "a", None, true, false, None);
        assert!(!out.changed);
        assert!(out.selection_changed);
        assert_eq!(split_for_render(&s, &st), ("", "Привет world", ""));

        // Ctrl+C copies selection without mutating buffer
        let out = apply_key_with_state(&mut s, &mut st, "c", None, true, false, None);
        assert!(!out.changed);
        assert_eq!(out.copy_text.as_deref(), Some("Привет world"));
        assert_eq!(s, "Привет world");

        // Ctrl+V replaces selection with sanitized clipboard text
        let out = apply_key_with_state(
            &mut s,
            &mut st,
            "v",
            None,
            true,
            false,
            Some("new\r\ntrack\n"),
        );
        assert!(out.changed);
        assert_eq!(s, "new  track ");
        assert_eq!(st.selection_range(&s), None);
        assert_eq!(st.cursor, s.len());

        // Select all then Ctrl+X cuts
        apply_key_with_state(&mut s, &mut st, "a", None, true, false, None);
        let out = apply_key_with_state(&mut s, &mut st, "x", None, true, false, None);
        assert!(out.changed);
        assert_eq!(out.copy_text.as_deref(), Some("new  track "));
        assert!(s.is_empty());
        assert_eq!(st.cursor, 0);
        assert_eq!(st.anchor, None);
    }

    #[test]
    fn ctrl_c_and_x_without_selection_are_noops() {
        let mut s = String::from("hello");
        let mut st = TextInputState::at_end(&s);
        let c = apply_key_with_state(&mut s, &mut st, "c", None, true, false, None);
        assert_eq!(c.copy_text, None);
        assert!(!c.changed);
        let x = apply_key_with_state(&mut s, &mut st, "x", None, true, false, None);
        assert_eq!(x.copy_text, None);
        assert!(!x.changed);
        assert_eq!(s, "hello");
    }

    #[test]
    fn ctrl_backspace_and_ctrl_delete_word_deletion() {
        let mut s = String::from("hello мир   test_123");
        let mut st = TextInputState::at_end(&s);

        // Delete previous word "test_123"
        let out = apply_key_with_state(&mut s, &mut st, "backspace", None, true, false, None);
        assert!(out.changed);
        assert_eq!(s, "hello мир   ");

        // Skip trailing whitespace and delete Cyrillic word "мир"
        let out = apply_key_with_state(&mut s, &mut st, "backspace", None, true, false, None);
        assert!(out.changed);
        assert_eq!(s, "hello ");

        // Jump home and Ctrl+Delete removes "hello"
        apply_key_with_state(&mut s, &mut st, "home", None, false, false, None);
        let out = apply_key_with_state(&mut s, &mut st, "delete", None, true, false, None);
        assert!(out.changed);
        assert_eq!(s, " ");
        assert_eq!(st.cursor, 0);
    }

    #[test]
    fn ctrl_backspace_deletes_active_selection_only() {
        let mut s = String::from("alpha beta gamma");
        let mut st = TextInputState {
            anchor: Some(6),
            cursor: 10,
        };
        assert_eq!(st.selected_text(&s), Some("beta"));
        let out = apply_key_with_state(&mut s, &mut st, "backspace", None, true, false, None);
        assert!(out.changed);
        assert_eq!(s, "alpha  gamma");
        assert_eq!(st.cursor, 6);
        assert_eq!(st.anchor, None);
    }

    #[test]
    fn home_end_arrows_and_shift_selection() {
        let mut s = String::from("ab cd ef");
        let mut st = TextInputState::at_end(&s);

        // Home moves to start
        apply_key_with_state(&mut s, &mut st, "home", None, false, false, None);
        assert_eq!(st.cursor, 0);

        // Shift+Right twice selects "ab"
        apply_key_with_state(&mut s, &mut st, "right", None, false, true, None);
        apply_key_with_state(&mut s, &mut st, "right", None, false, true, None);
        assert_eq!(split_for_render(&s, &st), ("", "ab", " cd ef"));

        // Plain Left collapses to start of selection (0)
        apply_key_with_state(&mut s, &mut st, "left", None, false, false, None);
        assert_eq!(st.cursor, 0);
        assert_eq!(st.anchor, None);

        // Shift+Ctrl+Right selects first word "ab"
        apply_key_with_state(&mut s, &mut st, "right", None, true, true, None);
        assert_eq!(st.selected_text(&s), Some("ab"));

        // Plain Right collapses to end of selection (2)
        apply_key_with_state(&mut s, &mut st, "right", None, false, false, None);
        assert_eq!(st.cursor, 2);
        assert_eq!(st.anchor, None);

        // Shift+End selects rest of string " cd ef"
        apply_key_with_state(&mut s, &mut st, "end", None, false, true, None);
        assert_eq!(split_for_render(&s, &st), ("ab", " cd ef", ""));

        // Typing replaces selection
        let out = apply_key_with_state(&mut s, &mut st, "!", Some("!"), false, false, None);
        assert!(out.changed);
        assert_eq!(s, "ab!");
        assert_eq!(st.cursor, 3);
        assert_eq!(st.anchor, None);

        // Shift+Home selects entire "ab!" backwards (anchor=3, cursor=0)
        apply_key_with_state(&mut s, &mut st, "home", None, false, true, None);
        assert_eq!(st.anchor, Some(3));
        assert_eq!(st.cursor, 0);
        assert_eq!(split_for_render(&s, &st), ("", "ab!", ""));

        // Shift+End returns caret to anchor, collapsing selection automatically
        apply_key_with_state(&mut s, &mut st, "end", None, false, true, None);
        assert_eq!(st.cursor, 3);
        assert_eq!(st.anchor, None);
    }

    #[test]
    fn text_edit_bank_per_field_isolation() {
        let mut bank = TextEditBank::new();
        let mut q = String::from("search");
        let mut t = String::from("token");
        bank.focus_at_end(ActiveTextField::Search, &q);
        bank.focus_select_all(ActiveTextField::AuthToken, &t);

        let sq = bank.get_mut(ActiveTextField::Search).expect("search slot");
        apply_key_with_state(&mut q, sq, "left", None, false, false, None);
        assert_eq!(sq.cursor, 5);

        let st = bank.get_mut(ActiveTextField::AuthToken).expect("token slot");
        assert_eq!(st.selected_text(&t), Some("token"));
        apply_key_with_state(&mut t, st, "backspace", None, false, false, None);
        assert!(t.is_empty());

        // Search state remained untouched
        assert_eq!(bank.get(ActiveTextField::Search).map(|s| s.cursor), Some(5));
        assert!(bank.get(ActiveTextField::None).is_none());
    }
}
