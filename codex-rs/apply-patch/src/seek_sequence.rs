#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FuzzyTier {
    TrimEnd,
    Trim,
    Normalise,
}

impl FuzzyTier {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::TrimEnd => "trailing-whitespace-insensitive",
            Self::Trim => "whitespace-insensitive",
            Self::Normalise => "unicode-normalized",
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum SeekResult {
    Found(usize),
    Ambiguous {
        tier: FuzzyTier,
        /// 0-based line indices of candidate matches (at least 2).
        matches: Vec<usize>,
    },
    NotFound,
}

/// Normalise common Unicode punctuation and spaces to their ASCII equivalents.
pub(crate) fn normalise(s: &str) -> String {
    s.trim()
        .chars()
        .map(|c| match c {
            // Various dash / hyphen code-points -> ASCII '-'
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
            | '\u{2212}' => '-',
            // Fancy single quotes -> '\''
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => '\'',
            // Fancy double quotes -> '"'
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
            // Non-breaking space and other odd spaces -> normal space
            '\u{00A0}' | '\u{2002}' | '\u{2003}' | '\u{2004}' | '\u{2005}' | '\u{2006}'
            | '\u{2007}' | '\u{2008}' | '\u{2009}' | '\u{200A}' | '\u{202F}' | '\u{205F}'
            | '\u{3000}' => ' ',
            other => other,
        })
        .collect::<String>()
}

/// Attempt to find the sequence of `pattern` lines within `lines` beginning at or after `start`.
///
/// Matches are attempted with decreasing strictness: exact match (preserving first-match
/// semantics), then ignoring trailing whitespace, then ignoring leading and trailing whitespace,
/// then after Unicode punctuation normalisation. Non-exact fuzzy tiers fail closed with
/// [`SeekResult::Ambiguous`] whenever more than one candidate block matches in the search range.
///
/// When `eof` is true, we first try matching at the exact end-of-file slice, and fall back to
/// searching from `start` if the tail slice does not match.
///
/// Special cases handled defensively:
///  - Empty `pattern` -> returns `SeekResult::Found(start)` (no-op match)
///  - `pattern.len() > lines.len()` or `start > lines.len() - pattern.len()` -> returns
///    `SeekResult::NotFound`
pub(crate) fn seek_sequence(
    lines: &[String],
    pattern: &[String],
    start: usize,
    eof: bool,
) -> SeekResult {
    if pattern.is_empty() {
        return SeekResult::Found(start);
    }

    if pattern.len() > lines.len() {
        return SeekResult::NotFound;
    }

    let max_start = lines.len() - pattern.len();
    if start > max_start {
        return SeekResult::NotFound;
    }

    if eof {
        let tail_result = seek_in_range(lines, pattern, max_start, max_start);
        if !matches!(tail_result, SeekResult::NotFound) {
            return tail_result;
        }
    }

    seek_in_range(lines, pattern, start, max_start)
}

fn seek_in_range(
    lines: &[String],
    pattern: &[String],
    range_start: usize,
    max_start: usize,
) -> SeekResult {
    // Exact match first (preserves first-match semantics).
    for i in range_start..=max_start {
        if lines[i..i + pattern.len()] == *pattern {
            return SeekResult::Found(i);
        }
    }

    // Non-exact fuzzy tiers require uniqueness.
    let result = find_unique_match(
        lines,
        pattern,
        range_start,
        max_start,
        FuzzyTier::TrimEnd,
        |line, pat| line.trim_end() == pat.trim_end(),
    );
    if !matches!(result, SeekResult::NotFound) {
        return result;
    }

    let result = find_unique_match(
        lines,
        pattern,
        range_start,
        max_start,
        FuzzyTier::Trim,
        |line, pat| line.trim() == pat.trim(),
    );
    if !matches!(result, SeekResult::NotFound) {
        return result;
    }

    find_unique_match(
        lines,
        pattern,
        range_start,
        max_start,
        FuzzyTier::Normalise,
        |line, pat| normalise(line) == normalise(pat),
    )
}

fn find_unique_match(
    lines: &[String],
    pattern: &[String],
    range_start: usize,
    max_start: usize,
    tier: FuzzyTier,
    mut line_eq: impl FnMut(&str, &str) -> bool,
) -> SeekResult {
    let mut matches = Vec::new();
    for i in range_start..=max_start {
        if pattern
            .iter()
            .enumerate()
            .all(|(p_idx, pat)| line_eq(&lines[i + p_idx], pat))
        {
            matches.push(i);
        }
    }
    match matches.as_slice() {
        [] => SeekResult::NotFound,
        [idx] => SeekResult::Found(*idx),
        _ => SeekResult::Ambiguous { tier, matches },
    }
}

#[cfg(test)]
mod tests {
    use super::SeekResult;
    use super::seek_sequence;
    use std::string::ToString;

    fn to_vec(strings: &[&str]) -> Vec<String> {
        strings.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn test_exact_match_finds_sequence() {
        let lines = to_vec(&["foo", "bar", "baz"]);
        let pattern = to_vec(&["bar", "baz"]);
        assert_eq!(
            seek_sequence(&lines, &pattern, /*start*/ 0, /*eof*/ false),
            SeekResult::Found(1)
        );
    }

    #[test]
    fn test_rstrip_match_ignores_trailing_whitespace() {
        let lines = to_vec(&["foo   ", "bar\t\t"]);
        // Pattern omits trailing whitespace.
        let pattern = to_vec(&["foo", "bar"]);
        assert_eq!(
            seek_sequence(&lines, &pattern, /*start*/ 0, /*eof*/ false),
            SeekResult::Found(0)
        );
    }

    #[test]
    fn test_trim_match_ignores_leading_and_trailing_whitespace() {
        let lines = to_vec(&["    foo   ", "   bar\t"]);
        // Pattern omits any additional whitespace.
        let pattern = to_vec(&["foo", "bar"]);
        assert_eq!(
            seek_sequence(&lines, &pattern, /*start*/ 0, /*eof*/ false),
            SeekResult::Found(0)
        );
    }

    #[test]
    fn test_pattern_longer_than_input_returns_none() {
        let lines = to_vec(&["just one line"]);
        let pattern = to_vec(&["too", "many", "lines"]);
        // Should not panic – must return NotFound when pattern cannot possibly fit.
        assert_eq!(
            seek_sequence(&lines, &pattern, /*start*/ 0, /*eof*/ false),
            SeekResult::NotFound
        );
    }
}
