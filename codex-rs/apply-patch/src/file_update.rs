use omc_exec_server::ExecutorFileSystem;
use omc_exec_server::FileSystemSandboxContext;
use omc_exec_server::ReadFileOptions;
use omc_utils_path_uri::PathUri;
use similar::TextDiff;

use std::collections::HashMap;

use crate::ApplyPatchError;
use crate::IoError;
use crate::UpdateFileChunk;
use crate::seek_sequence;
use crate::seek_sequence::FuzzyTier;
use crate::seek_sequence::SeekResult;
use crate::text_file::Replacement;
use crate::text_file::SourceFile;

const MAX_REPORTED_CANDIDATES: usize = 5;
const MAX_SNIPPET_LINES: usize = 3;
const MAX_SNIPPET_LINE_CHARS: usize = 120;
const MAX_COMPARE_CHARS: usize = 256;
const MIN_NEAREST_SCORE: f64 = 0.2;

#[cfg(test)]
#[path = "file_update_tests.rs"]
mod tests;

pub(crate) struct AppliedPatch {
    pub(crate) original_contents: String,
    pub(crate) new_contents: String,
}

/// Return *only* the new file contents (joined into a single `String`) after
/// applying the chunks to the file at `path`.
pub(crate) async fn derive_new_contents_from_chunks(
    path: &PathUri,
    chunks: &[UpdateFileChunk],
    fs: &dyn ExecutorFileSystem,
    follow_symlinks: bool,
    sandbox: Option<&FileSystemSandboxContext>,
) -> std::result::Result<AppliedPatch, ApplyPatchError> {
    let original_contents = fs
        .read_file_text(path, ReadFileOptions { follow_symlinks }, sandbox)
        .await
        .map_err(|err| {
            ApplyPatchError::IoError(IoError {
                context: format!(
                    "Failed to read file to update {}",
                    path.inferred_native_path_string()
                ),
                source: err,
            })
        })?;

    let path_text = path.inferred_native_path_string();
    let mut source_file = SourceFile::parse(&original_contents);
    let original_lines = source_file.line_texts();
    let replacements = compute_replacements(&original_lines, &path_text, chunks)?;
    source_file.apply_replacements(&replacements);
    let new_contents = source_file.into_contents();
    Ok(AppliedPatch {
        original_contents,
        new_contents,
    })
}

/// Compute a list of replacements needed to transform `original_lines` into the
/// new lines, given the patch `chunks`. Each replacement is returned as
/// `(start_index, old_len, new_lines)`.
fn compute_replacements(
    original_lines: &[String],
    path: &str,
    chunks: &[UpdateFileChunk],
) -> std::result::Result<Vec<Replacement>, ApplyPatchError> {
    let mut replacements: Vec<Replacement> = Vec::new();
    let mut line_index: usize = 0;

    for chunk in chunks {
        // If a chunk has a `change_context`, we use seek_sequence to find it, then
        // adjust our `line_index` to continue from there.
        if let Some(ctx_line) = &chunk.change_context {
            match seek_sequence::seek_sequence(
                original_lines,
                std::slice::from_ref(ctx_line),
                line_index,
                /*eof*/ false,
            ) {
                SeekResult::Found(idx) => {
                    line_index = idx + 1;
                }
                SeekResult::Ambiguous { tier, matches } => {
                    return Err(ApplyPatchError::ComputeReplacements(
                        format_ambiguous_match_error(
                            path,
                            line_index,
                            tier,
                            &matches,
                            Some(ctx_line),
                            &[],
                        ),
                    ));
                }
                SeekResult::NotFound => {
                    return Err(ApplyPatchError::ComputeReplacements(
                        format_missing_match_error(
                            path,
                            original_lines,
                            line_index,
                            Some(ctx_line),
                            std::slice::from_ref(ctx_line),
                        ),
                    ));
                }
            }
        }

        if chunk.old_lines.is_empty() {
            replacements.push((original_lines.len(), 0, chunk.new_lines.clone()));
            continue;
        }

        // Otherwise, try to match the existing lines in the file with the old lines
        // from the chunk. If found, schedule that region for replacement.
        // Attempt to locate the `old_lines` verbatim within the file.  In many
        // real‑world diffs the last element of `old_lines` is an *empty* string
        // representing the terminating newline of the region being replaced.
        // This sentinel is not present in `original_lines` because `SourceFile`
        // stores the terminator on the preceding line rather than as an extra
        // trailing element. If a direct search fails and the pattern ends with
        // an empty string, retry without that final element so modifications
        // touching the end‑of‑file can be located reliably.

        let mut pattern: &[String] = &chunk.old_lines;
        let mut found =
            seek_sequence::seek_sequence(original_lines, pattern, line_index, chunk.is_end_of_file);

        let mut new_slice: &[String] = &chunk.new_lines;

        if matches!(found, SeekResult::NotFound) && pattern.last().is_some_and(String::is_empty) {
            // Retry without the trailing empty line which represents the final
            // newline in the file.
            pattern = &pattern[..pattern.len() - 1];
            if new_slice.last().is_some_and(String::is_empty) {
                new_slice = &new_slice[..new_slice.len() - 1];
            }

            found = seek_sequence::seek_sequence(
                original_lines,
                pattern,
                line_index,
                chunk.is_end_of_file,
            );
        }

        match found {
            SeekResult::Found(start_idx) => {
                // Context lines occur in both sides of a patch chunk. Keep those
                // original lines in place so their exact contents and terminators
                // survive, especially when the file has mixed line endings.
                let mut old_start = 0;
                let mut new_start = 0;
                for &(old_context, new_context) in &chunk.context_line_indices {
                    // A trailing empty context line can be removed from `pattern`
                    // and `new_slice` above when it represents the final newline.
                    if old_context >= pattern.len() || new_context >= new_slice.len() {
                        break;
                    }
                    if old_start != old_context || new_start != new_context {
                        replacements.push((
                            start_idx + old_start,
                            old_context - old_start,
                            new_slice[new_start..new_context].to_vec(),
                        ));
                    }
                    old_start = old_context + 1;
                    new_start = new_context + 1;
                }
                if old_start != pattern.len() || new_start != new_slice.len() {
                    replacements.push((
                        start_idx + old_start,
                        pattern.len() - old_start,
                        new_slice[new_start..].to_vec(),
                    ));
                }
                line_index = start_idx + pattern.len();
            }
            SeekResult::Ambiguous { tier, matches } => {
                return Err(ApplyPatchError::ComputeReplacements(
                    format_ambiguous_match_error(
                        path,
                        line_index,
                        tier,
                        &matches,
                        /*context*/ None,
                        &chunk.old_lines,
                    ),
                ));
            }
            SeekResult::NotFound => {
                return Err(ApplyPatchError::ComputeReplacements(
                    format_missing_match_error(
                        path,
                        original_lines,
                        line_index,
                        /*context*/ None,
                        &chunk.old_lines,
                    ),
                ));
            }
        }
    }

    replacements.sort_by_key(|(index, _, _)| *index);

    Ok(replacements)
}

fn format_line_numbers(indices: &[usize]) -> String {
    let displayed = indices
        .iter()
        .take(MAX_REPORTED_CANDIDATES)
        .map(|idx| (idx + 1).to_string())
        .collect::<Vec<_>>()
        .join(", ");
    if indices.len() > MAX_REPORTED_CANDIDATES {
        format!(
            "{displayed} (and {} more)",
            indices.len() - MAX_REPORTED_CANDIDATES
        )
    } else {
        displayed
    }
}

fn format_cursor_info(cursor: usize, total_lines: usize) -> String {
    let cursor_line = cursor + 1;
    if total_lines == 0 {
        format!("searching from line {cursor_line}; file is empty")
    } else if cursor_line > total_lines {
        let noun = if total_lines == 1 { "line" } else { "lines" };
        format!("searching from line {cursor_line}; file has {total_lines} {noun}")
    } else {
        format!("searching from line {cursor_line}")
    }
}

fn format_ambiguous_match_error(
    path: &str,
    cursor: usize,
    tier: FuzzyTier,
    matches: &[usize],
    context: Option<&str>,
    old_lines: &[String],
) -> String {
    let cursor_line = cursor + 1;
    let tier_label = tier.label();
    let lines = format_line_numbers(matches);
    match context {
        Some(ctx_line) => format!(
            "Ambiguous context '{ctx_line}' in {path} starting from line {cursor_line} ({tier_label} match at lines {lines}). Provide more surrounding context."
        ),
        None => {
            let expected = old_lines.join("\n");
            format!(
                "Ambiguous match for expected lines in {path} starting from line {cursor_line} ({tier_label} match at lines {lines}). Provide more surrounding context:\n{expected}"
            )
        }
    }
}

fn format_missing_match_error(
    path: &str,
    original_lines: &[String],
    cursor: usize,
    context: Option<&str>,
    pattern: &[String],
) -> String {
    let cursor_info = format_cursor_info(cursor, original_lines.len());
    let mut message = match context {
        Some(ctx_line) => {
            format!("Failed to find context '{ctx_line}' in {path} ({cursor_info}).")
        }
        None => {
            let expected = pattern.join("\n");
            format!("Failed to find expected lines in {path} ({cursor_info}):\n{expected}")
        }
    };
    if let Some(snippet) = format_nearest_candidate(original_lines, pattern, cursor) {
        message.push('\n');
        message.push_str(&snippet);
    }
    message
}

fn format_nearest_candidate(
    lines: &[String],
    pattern: &[String],
    cursor: usize,
) -> Option<String> {
    if lines.is_empty() {
        return None;
    }

    let window_len = pattern.len().max(1).min(lines.len());
    let max_start = lines.len() - window_len;

    let norm_pattern: Vec<String> = pattern
        .iter()
        .map(|line| seek_sequence::normalise(line))
        .collect();
    let has_non_empty_pattern = norm_pattern.iter().any(|line| !line.is_empty());

    let mut best: Option<(usize, f64)> = None;
    for start in 0..=max_start {
        let score = score_window(
            &lines[start..start + window_len],
            &norm_pattern,
            has_non_empty_pattern,
        );
        let replace = match best {
            None => true,
            Some((best_start, best_score)) => is_better_candidate(
                (start, score),
                (best_start, best_score),
                cursor,
            ),
        };
        if replace {
            best = Some((start, score));
        }
    }

    let (candidate_start, score) = best?;
    let start = if score >= MIN_NEAREST_SCORE {
        candidate_start
    } else {
        cursor.min(max_start)
    };
    let end = start + window_len;
    let before_cursor = start < cursor && score >= MIN_NEAREST_SCORE;
    let location_note = if before_cursor {
        " (before cursor)"
    } else {
        ""
    };

    let mut out = if window_len == 1 {
        format!("Nearest candidate at line {}{location_note}:", start + 1)
    } else {
        format!(
            "Nearest candidate at lines {}-{end}{location_note}:",
            start + 1
        )
    };

    let shown_len = window_len.min(MAX_SNIPPET_LINES);
    for offset in 0..shown_len {
        let line_no = start + offset + 1;
        let snippet = truncate_snippet_line(&lines[start + offset]);
        out.push_str(&format!("\n  {line_no}: {snippet}"));
    }
    if window_len > shown_len {
        out.push_str("\n  ...");
    }

    Some(out)
}

fn is_better_candidate(
    candidate: (usize, f64),
    current: (usize, f64),
    cursor: usize,
) -> bool {
    const EPS: f64 = 1e-6;
    let (cand_start, cand_score) = candidate;
    let (curr_start, curr_score) = current;

    if cand_score > curr_score + EPS {
        return true;
    }
    if (cand_score - curr_score).abs() <= EPS {
        let cand_after = cand_start >= cursor;
        let curr_after = curr_start >= cursor;
        if cand_after != curr_after {
            return cand_after;
        }
        return cand_start.abs_diff(cursor) < curr_start.abs_diff(cursor);
    }
    false
}

fn score_window(window: &[String], norm_pattern: &[String], has_non_empty_pattern: bool) -> f64 {
    let mut total = 0.0;
    let mut count = 0usize;
    for (actual, expected_norm) in window.iter().zip(norm_pattern.iter()) {
        if has_non_empty_pattern && expected_norm.is_empty() {
            continue;
        }
        let actual_norm = seek_sequence::normalise(actual);
        total += line_similarity(&actual_norm, expected_norm);
        count += 1;
    }
    if count == 0 {
        0.0
    } else {
        total / count as f64
    }
}

fn line_similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }

    let a_chars: Vec<char> = a.chars().take(MAX_COMPARE_CHARS).collect();
    let b_chars: Vec<char> = b.chars().take(MAX_COMPARE_CHARS).collect();
    if a_chars.len() < 2 || b_chars.len() < 2 {
        return 0.0;
    }

    let a_bigrams = bigram_counts(&a_chars);
    let b_bigrams = bigram_counts(&b_chars);
    let (smaller, larger) = if a_bigrams.len() <= b_bigrams.len() {
        (&a_bigrams, &b_bigrams)
    } else {
        (&b_bigrams, &a_bigrams)
    };

    let mut overlap = 0usize;
    for (gram, &count) in smaller {
        if let Some(&other) = larger.get(gram) {
            overlap += count.min(other);
        }
    }

    let total = (a_chars.len() - 1) + (b_chars.len() - 1);
    (2 * overlap) as f64 / total as f64
}

fn bigram_counts(chars: &[char]) -> HashMap<(char, char), usize> {
    let mut counts = HashMap::new();
    for pair in chars.windows(2) {
        *counts.entry((pair[0], pair[1])).or_insert(0) += 1;
    }
    counts
}

fn truncate_snippet_line(line: &str) -> String {
    let mut iter = line.chars();
    let truncated: String = iter.by_ref().take(MAX_SNIPPET_LINE_CHARS).collect();
    if iter.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

/// Intended result of a file update for apply_patch.
#[derive(Debug, Eq, PartialEq)]
pub struct ApplyPatchFileUpdate {
    pub(crate) unified_diff: String,
    pub(crate) original_content: String,
    pub(crate) content: String,
}

pub async fn unified_diff_from_chunks(
    path: &PathUri,
    chunks: &[UpdateFileChunk],
    fs: &dyn ExecutorFileSystem,
    sandbox: Option<&FileSystemSandboxContext>,
) -> std::result::Result<ApplyPatchFileUpdate, ApplyPatchError> {
    unified_diff_from_chunks_with_context(path, chunks, /*context*/ 1, fs, sandbox).await
}

pub async fn unified_diff_from_chunks_with_context(
    path: &PathUri,
    chunks: &[UpdateFileChunk],
    context: usize,
    fs: &dyn ExecutorFileSystem,
    sandbox: Option<&FileSystemSandboxContext>,
) -> std::result::Result<ApplyPatchFileUpdate, ApplyPatchError> {
    let AppliedPatch {
        original_contents,
        new_contents,
    } = derive_new_contents_from_chunks(path, chunks, fs, /*follow_symlinks*/ true, sandbox)
        .await?;
    let text_diff = TextDiff::from_lines(&original_contents, &new_contents);
    let unified_diff = text_diff.unified_diff().context_radius(context).to_string();
    Ok(ApplyPatchFileUpdate {
        unified_diff,
        original_content: original_contents,
        content: new_contents,
    })
}
