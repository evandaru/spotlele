//! Filename scoring shared by the instant index filter and the
//! mdfind candidate re-filter. Pure string logic, no I/O.

/// Score one query token against a lowercase file name.
/// Returns (score, is_strong): strong = name-prefix or word-boundary
/// prefix. Substring scores require `allow_substring` (query length >= 2).
pub(crate) fn token_match(token: &str, name: &str, allow_substring: bool) -> Option<(i32, bool)> {
    if name.starts_with(token) {
        return Some((3000 - name.len() as i32, true));
    }
    let mut prev: Option<char> = None;
    for (i, c) in name.char_indices() {
        if i > 0 {
            if let Some(p) = prev {
                if !p.is_alphanumeric() && c.is_alphanumeric() && name[i..].starts_with(token) {
                    return Some((2000 - i as i32, true));
                }
            }
        }
        prev = Some(c);
    }
    if allow_substring {
        if let Some(pos) = name.find(token) {
            return Some((1000 - pos as i32, false));
        }
    }
    None
}

/// All tokens must match; the entry score is the sum. No subsequence
/// matching for files (that stays an apps-only behavior).
pub(crate) fn score_tokens(name_lower: &str, tokens: &[&str], allow_substring: bool) -> Option<i32> {
    let mut sum = 0i32;
    for t in tokens {
        sum += token_match(t, name_lower, allow_substring)?.0;
    }
    Some(sum)
}
