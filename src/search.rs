//! In-document search state and UTF-8-safe editor match finding for mdpeek.

use std::ops::Range;

/// UI and match state for the find bar (`Ctrl+F`).
#[derive(Default)]
pub struct SearchState {
    pub open: bool,
    pub query: String,
    pub case_sensitive: bool,
    pub focus_requested: bool,
    pub editor_matches: Vec<Range<usize>>,
    pub active_editor_match: Option<usize>,
    pub pending_scroll_editor: bool,
}

impl SearchState {
    /// Whether an active non-empty search query is driving highlights.
    pub fn is_active(&self) -> bool {
        self.open && !self.query.is_empty()
    }

    /// Recompute editor matches against `raw` and keep `active_editor_match` in bounds.
    pub fn refresh_editor_matches(&mut self, raw: &str) {
        if !self.is_active() {
            self.editor_matches.clear();
            self.active_editor_match = None;
            return;
        }
        let prev_start = self
            .active_editor_match
            .and_then(|i| self.editor_matches.get(i))
            .map(|r| r.start);
        self.editor_matches = find_editor_matches(raw, &self.query, self.case_sensitive);
        self.active_editor_match = if self.editor_matches.is_empty() {
            None
        } else if let Some(anchor) = prev_start {
            self.editor_matches
                .iter()
                .position(|r| r.start >= anchor)
                .or(Some(0))
        } else {
            Some(0)
        };
    }

    /// Move `active_editor_match` forward or backward by `delta` with wrap-around.
    pub fn step_editor_match(&mut self, delta: isize) {
        self.active_editor_match =
            next_match_index(self.active_editor_match, self.editor_matches.len(), delta);
        if self.active_editor_match.is_some() {
            self.pending_scroll_editor = true;
        }
    }

    /// Clear match results without closing the bar (e.g., when switching documents).
    pub fn clear_results(&mut self) {
        self.editor_matches.clear();
        self.active_editor_match = None;
        self.pending_scroll_editor = false;
    }
}

/// Compute the wrapped match index after moving by `delta` from `current`.
pub fn next_match_index(current: Option<usize>, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let count = len.cast_signed();
    let idx = match current {
        Some(i) => (i.cast_signed() + delta).rem_euclid(count),
        None if delta >= 0 => 0,
        None => count.saturating_sub(1),
    };
    Some(idx.cast_unsigned())
}

/// Find all non-overlapping UTF-8 byte ranges matching literal `query` inside `text`.
pub fn find_editor_matches(text: &str, query: &str, case_sensitive: bool) -> Vec<Range<usize>> {
    if query.is_empty() || text.is_empty() {
        return Vec::new();
    }
    if case_sensitive {
        return text
            .match_indices(query)
            .map(|(start, m)| start..(start + m.len()))
            .collect();
    }
    if query.is_ascii() {
        return find_ascii_case_insensitive(text, query);
    }
    find_unicode_case_insensitive(text, query)
}

fn find_ascii_case_insensitive(text: &str, query: &str) -> Vec<Range<usize>> {
    let hay = text.as_bytes();
    let needle = query.as_bytes();
    let mut matches: Vec<Range<usize>> = Vec::new();
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if hay[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            matches.push(i..(i + needle.len()));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    matches
}

fn find_unicode_case_insensitive(text: &str, query: &str) -> Vec<Range<usize>> {
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut folded = String::with_capacity(text.len());
    let mut byte_starts = Vec::with_capacity(text.len());
    let mut byte_ends = Vec::with_capacity(text.len());
    for (orig_start, ch) in text.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        for lower in ch.to_lowercase() {
            let mut buf = [0u8; 4];
            let enc = lower.encode_utf8(&mut buf);
            for _ in enc.as_bytes() {
                byte_starts.push(orig_start);
                byte_ends.push(orig_end);
            }
            folded.push_str(enc);
        }
    }

    let mut matches: Vec<Range<usize>> = Vec::new();
    for (f_start, _) in folded.match_indices(&needle) {
        let f_end = f_start + needle.len();
        if let (Some(&orig_start), Some(&orig_end)) =
            (byte_starts.get(f_start), byte_ends.get(f_end - 1))
            && orig_start < orig_end
            && text.is_char_boundary(orig_start)
            && text.is_char_boundary(orig_end)
            && matches.last().is_none_or(|prev| orig_start >= prev.end)
        {
            matches.push(orig_start..orig_end);
        }
    }
    matches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_case_sensitive_and_insensitive_ascii_matches() {
        let text = "Hello world, hello RUST, hElLo!";
        let ci = find_editor_matches(text, "hello", false);
        assert_eq!(ci.len(), 3);
        assert_eq!(&text[ci[0].clone()], "Hello");
        assert_eq!(&text[ci[1].clone()], "hello");
        assert_eq!(&text[ci[2].clone()], "hElLo");

        let cs = find_editor_matches(text, "hello", true);
        assert_eq!(cs.len(), 1);
        assert_eq!(&text[cs[0].clone()], "hello");
    }

    #[test]
    fn finds_unicode_case_insensitive_matches_safely() {
        let text = "Café ☕ and CAFÉ!";
        let found = find_editor_matches(text, "café", false);
        assert_eq!(found.len(), 2);
        assert_eq!(&text[found[0].clone()], "Café");
        assert_eq!(&text[found[1].clone()], "CAFÉ");
    }

    #[test]
    fn handles_empty_and_non_overlapping_queries() {
        assert!(find_editor_matches("abc", "", false).is_empty());
        assert!(find_editor_matches("", "a", false).is_empty());
        let found = find_editor_matches("aaaa", "aa", true);
        assert_eq!(found, vec![0..2, 2..4]);
    }

    #[test]
    fn wraps_navigation_index() {
        assert_eq!(next_match_index(None, 0, 1), None);
        assert_eq!(next_match_index(None, 3, 1), Some(0));
        assert_eq!(next_match_index(None, 3, -1), Some(2));
        assert_eq!(next_match_index(Some(2), 3, 1), Some(0));
        assert_eq!(next_match_index(Some(0), 3, -1), Some(2));
    }

    #[test]
    fn refresh_anchors_nearest_match_and_clears_when_closed() {
        let mut s = SearchState {
            open: true,
            query: "foo".to_owned(),
            ..SearchState::default()
        };
        s.refresh_editor_matches("foo bar foo baz foo");
        assert_eq!(s.editor_matches.len(), 3);
        s.step_editor_match(1);
        assert_eq!(s.active_editor_match, Some(1));

        s.refresh_editor_matches("zzz foo bar foo");
        assert_eq!(s.active_editor_match, Some(1));

        s.open = false;
        s.refresh_editor_matches("foo bar foo");
        assert!(s.editor_matches.is_empty());
        assert_eq!(s.active_editor_match, None);
    }
}
