use assert_cmd::Command;
use pretty_assertions::assert_eq;
use std::fs;
use std::path::Path;
use tempfile::tempdir;

fn run_apply_patch(dir: &Path, patch: &str) -> anyhow::Result<std::process::Output> {
    let output = Command::new(omc_utils_cargo_bin::cargo_bin("apply_patch")?)
        .current_dir(dir)
        .arg(patch)
        .output()?;
    Ok(output)
}

fn stderr_text(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn rejects_ambiguous_trim_end_fuzzy_match() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("trim_end.txt");
    let original = "alpha   \nbeta\ngamma\nalpha\t\nbeta\n";
    fs::write(&target, original)?;

    let patch = "*** Begin Patch\n*** Update File: trim_end.txt\n@@\n alpha\n-beta\n+BETA\n*** End Patch";
    let output = run_apply_patch(tmp.path(), patch)?;
    let stderr = stderr_text(&output);

    assert!(!output.status.success(), "expected ambiguity failure, got success");
    assert!(
        stderr.to_ascii_lowercase().contains("ambiguous"),
        "expected ambiguity error, got: {stderr}"
    );
    assert!(
        stderr.contains("1") && stderr.contains("4"),
        "expected candidate line numbers 1 and 4, got: {stderr}"
    );
    assert!(
        stderr.to_ascii_lowercase().contains("context"),
        "expected request for more surrounding context, got: {stderr}"
    );
    assert_eq!(fs::read_to_string(&target)?, original);
    Ok(())
}

#[test]
fn rejects_ambiguous_trim_fuzzy_match() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("trim.txt");
    let original = "    let x = 1;\n    return x;\n\n        let x = 1;\n        return x;\n";
    fs::write(&target, original)?;

    let patch = "*** Begin Patch\n*** Update File: trim.txt\n@@\n let x = 1;\n-return x;\n+return x + 1;\n*** End Patch";
    let output = run_apply_patch(tmp.path(), patch)?;
    let stderr = stderr_text(&output);

    assert!(!output.status.success(), "expected ambiguity failure, got success");
    assert!(
        stderr.to_ascii_lowercase().contains("ambiguous"),
        "expected ambiguity error, got: {stderr}"
    );
    assert!(
        stderr.contains("1") && stderr.contains("4"),
        "expected candidate line numbers 1 and 4, got: {stderr}"
    );
    assert_eq!(fs::read_to_string(&target)?, original);
    Ok(())
}

#[test]
fn rejects_ambiguous_unicode_normalise_fuzzy_match() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("unicode.txt");
    let original = "// foo \u{2014} bar\nvalue = 1\n// foo \u{2013} bar\nvalue = 1\n";
    fs::write(&target, original)?;

    let patch =
        "*** Begin Patch\n*** Update File: unicode.txt\n@@\n // foo - bar\n-value = 1\n+value = 2\n*** End Patch";
    let output = run_apply_patch(tmp.path(), patch)?;
    let stderr = stderr_text(&output);

    assert!(!output.status.success(), "expected ambiguity failure, got success");
    assert!(
        stderr.to_ascii_lowercase().contains("ambiguous"),
        "expected ambiguity error, got: {stderr}"
    );
    assert!(
        stderr.contains("1") && stderr.contains("3"),
        "expected candidate line numbers 1 and 3, got: {stderr}"
    );
    assert_eq!(fs::read_to_string(&target)?, original);
    Ok(())
}

#[test]
fn rejects_ambiguous_fuzzy_change_context() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("ctx.rs");
    let original = "    fn run() {\n        step(1);\n    }\n    fn run() {   \n        step(1);\n    }\n";
    fs::write(&target, original)?;

    let patch =
        "*** Begin Patch\n*** Update File: ctx.rs\n@@ fn run() {\n-step(1);\n+step(2);\n*** End Patch";
    let output = run_apply_patch(tmp.path(), patch)?;
    let stderr = stderr_text(&output);

    assert!(!output.status.success(), "expected ambiguity failure, got success");
    assert!(
        stderr.to_ascii_lowercase().contains("ambiguous"),
        "expected ambiguity error, got: {stderr}"
    );
    assert!(
        stderr.contains("1") && stderr.contains("4"),
        "expected candidate line numbers 1 and 4, got: {stderr}"
    );
    assert_eq!(fs::read_to_string(&target)?, original);
    Ok(())
}

#[test]
fn exact_match_preserves_first_match_when_duplicated() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("exact_dup.txt");
    let original = "alpha\nbeta\ngamma\nalpha\nbeta\n";
    fs::write(&target, original)?;

    let patch =
        "*** Begin Patch\n*** Update File: exact_dup.txt\n@@\n alpha\n-beta\n+BETA\n*** End Patch";
    let output = run_apply_patch(tmp.path(), patch)?;

    assert!(
        output.status.success(),
        "expected exact match to succeed, stderr: {}",
        stderr_text(&output)
    );
    assert_eq!(
        fs::read_to_string(&target)?,
        "alpha\nBETA\ngamma\nalpha\nbeta\n"
    );
    Ok(())
}

#[test]
fn unique_fuzzy_matches_continue_to_apply() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("unique_fuzzy.txt");
    let original = "head   \n    indented\n// note \u{2014} end\n";
    fs::write(&target, original)?;

    let patch = concat!(
        "*** Begin Patch\n",
        "*** Update File: unique_fuzzy.txt\n",
        "@@\n",
        "-head\n",
        "+HEAD\n",
        "@@\n",
        "-indented\n",
        "+INDENTED\n",
        "@@\n",
        "-// note - end\n",
        "+// note - END\n",
        "*** End Patch"
    );
    let output = run_apply_patch(tmp.path(), patch)?;

    assert!(
        output.status.success(),
        "expected unique fuzzy matches to succeed, stderr: {}",
        stderr_text(&output)
    );
    assert_eq!(
        fs::read_to_string(&target)?,
        "HEAD\nINDENTED\n// note - END\n"
    );
    Ok(())
}

#[test]
fn end_of_file_falls_back_to_cursor_when_tail_differs() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("eof_fallback.txt");
    let original = "alpha\nbeta\nfooter1\nfooter2\n";
    fs::write(&target, original)?;

    let patch = concat!(
        "*** Begin Patch\n",
        "*** Update File: eof_fallback.txt\n",
        "@@\n",
        " alpha\n",
        "-beta\n",
        "+BETA\n",
        "*** End of File\n",
        "*** End Patch"
    );
    let output = run_apply_patch(tmp.path(), patch)?;

    assert!(
        output.status.success(),
        "expected EOF fallback from cursor to succeed, stderr: {}",
        stderr_text(&output)
    );
    assert_eq!(
        fs::read_to_string(&target)?,
        "alpha\nBETA\nfooter1\nfooter2\n"
    );
    Ok(())
}

#[test]
fn end_of_file_prefers_tail_when_tail_matches() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("eof_tail.txt");
    let original = "alpha\nbeta\nsep\nalpha\nbeta\n";
    fs::write(&target, original)?;

    let patch = concat!(
        "*** Begin Patch\n",
        "*** Update File: eof_tail.txt\n",
        "@@\n",
        " alpha\n",
        "-beta\n",
        "+BETA\n",
        "*** End of File\n",
        "*** End Patch"
    );
    let output = run_apply_patch(tmp.path(), patch)?;

    assert!(
        output.status.success(),
        "expected EOF tail match to succeed, stderr: {}",
        stderr_text(&output)
    );
    assert_eq!(
        fs::read_to_string(&target)?,
        "alpha\nbeta\nsep\nalpha\nBETA\n"
    );
    Ok(())
}

#[test]
fn end_of_file_fallback_rejects_ambiguous_fuzzy_match() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("eof_ambig.txt");
    let original = "    item\n    val\n    item\n    val\nfooter\n";
    fs::write(&target, original)?;

    let patch = concat!(
        "*** Begin Patch\n",
        "*** Update File: eof_ambig.txt\n",
        "@@\n",
        " item\n",
        "-val\n",
        "+VAL\n",
        "*** End of File\n",
        "*** End Patch"
    );
    let output = run_apply_patch(tmp.path(), patch)?;
    let stderr = stderr_text(&output);

    assert!(
        !output.status.success(),
        "expected ambiguity failure during EOF fallback, got success"
    );
    assert!(
        stderr.to_ascii_lowercase().contains("ambiguous"),
        "expected ambiguity error, got: {stderr}"
    );
    assert!(
        stderr.contains("1") && stderr.contains("3"),
        "expected candidate lines 1 and 3, got: {stderr}"
    );
    assert_eq!(fs::read_to_string(&target)?, original);
    Ok(())
}

#[test]
fn end_of_file_rejects_ambiguous_fuzzy_match_with_eof_candidate() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("eof_tail_fuzzy_ambig.txt");
    let original = "    item\n    val\nsep\n    item\n    val\n";
    fs::write(&target, original)?;

    let patch = concat!(
        "*** Begin Patch\n",
        "*** Update File: eof_tail_fuzzy_ambig.txt\n",
        "@@\n",
        " item\n",
        "-val\n",
        "+VAL\n",
        "*** End of File\n",
        "*** End Patch"
    );
    let output = run_apply_patch(tmp.path(), patch)?;
    let stderr = stderr_text(&output);

    assert!(
        !output.status.success(),
        "expected ambiguity failure for fuzzy EOF candidate, got success"
    );
    assert!(
        stderr.to_ascii_lowercase().contains("ambiguous"),
        "expected ambiguity error, got: {stderr}"
    );
    assert!(
        stderr.contains("1") && stderr.contains("4"),
        "expected candidate lines 1 and 4, got: {stderr}"
    );
    assert_eq!(fs::read_to_string(&target)?, original);
    Ok(())
}

#[test]
fn mismatch_after_first_chunk_reports_cursor_line_and_nearest_candidate() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("diag_hunk.rs");
    let original = "line1\nline2\nline3\nfn compute_totals(x: i32) {\n    x + 1\n}\n";
    fs::write(&target, original)?;

    let patch = concat!(
        "*** Begin Patch\n",
        "*** Update File: diag_hunk.rs\n",
        "@@\n",
        "-line2\n",
        "+LINE2\n",
        "@@\n",
        "-fn compute_total(x: i32) {\n",
        "+fn compute_total(x: i64) {\n",
        "*** End Patch"
    );
    let output = run_apply_patch(tmp.path(), patch)?;
    let stderr = stderr_text(&output);

    assert!(!output.status.success());
    assert!(
        stderr.contains("Failed to find expected lines in"),
        "expected prefix, got: {stderr}"
    );
    assert!(
        stderr.contains("line 3"),
        "expected 1-based cursor line 3, got: {stderr}"
    );
    assert!(
        stderr.contains("line 4"),
        "expected nearest candidate line 4, got: {stderr}"
    );
    assert!(
        stderr.contains("fn compute_totals(x: i32) {"),
        "expected nearest candidate snippet, got: {stderr}"
    );
    assert_eq!(fs::read_to_string(&target)?, original);
    Ok(())
}

#[test]
fn mismatch_before_cursor_reports_cursor_line_and_before_cursor_candidate() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("diag_order.txt");
    let original = "first\nsecond\nthird\nfourth\n";
    fs::write(&target, original)?;

    let patch = concat!(
        "*** Begin Patch\n",
        "*** Update File: diag_order.txt\n",
        "@@\n",
        "-third\n",
        "+THIRD\n",
        "@@\n",
        "-first\n",
        "+FIRST\n",
        "*** End Patch"
    );
    let output = run_apply_patch(tmp.path(), patch)?;
    let stderr = stderr_text(&output);

    assert!(!output.status.success());
    assert!(
        stderr.contains("line 4"),
        "expected 1-based cursor line 4, got: {stderr}"
    );
    assert!(
        stderr.contains("line 1"),
        "expected candidate line 1, got: {stderr}"
    );
    assert!(
        stderr.contains("before cursor"),
        "expected before cursor note, got: {stderr}"
    );
    assert!(
        stderr.contains("first"),
        "expected candidate snippet, got: {stderr}"
    );
    assert_eq!(fs::read_to_string(&target)?, original);
    Ok(())
}

#[test]
fn context_mismatch_reports_cursor_line_and_nearest_candidate() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("diag_ctx.rs");
    let original = "header\nbody\nfn handle_request() {\n    ok();\n}\n";
    fs::write(&target, original)?;

    let patch = concat!(
        "*** Begin Patch\n",
        "*** Update File: diag_ctx.rs\n",
        "@@\n",
        "-header\n",
        "+HEADER\n",
        "@@ fn handle_requests() {\n",
        "-ok();\n",
        "+done();\n",
        "*** End Patch"
    );
    let output = run_apply_patch(tmp.path(), patch)?;
    let stderr = stderr_text(&output);

    assert!(!output.status.success());
    assert!(
        stderr.contains("Failed to find context 'fn handle_requests() {'"),
        "expected context failure prefix, got: {stderr}"
    );
    assert!(
        stderr.contains("line 2"),
        "expected 1-based cursor line 2, got: {stderr}"
    );
    assert!(
        stderr.contains("line 3"),
        "expected nearest candidate line 3, got: {stderr}"
    );
    assert!(
        stderr.contains("fn handle_request() {"),
        "expected nearest candidate snippet, got: {stderr}"
    );
    assert_eq!(fs::read_to_string(&target)?, original);
    Ok(())
}

#[test]
fn mismatch_on_multibyte_utf8_long_line_truncates_safely() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("utf8_long.txt");
    let long_line = format!("配置说明：{}", "中文内容测试".repeat(30));
    fs::write(&target, format!("{long_line}\n"))?;

    let patch = concat!(
        "*** Begin Patch\n",
        "*** Update File: utf8_long.txt\n",
        "@@\n",
        "-配置说明：中文内容测试不一样\n",
        "+changed\n",
        "*** End Patch"
    );
    let output = run_apply_patch(tmp.path(), patch)?;
    let stderr = stderr_text(&output);

    assert!(!output.status.success());
    assert!(
        stderr.contains("line 1"),
        "expected cursor/candidate line 1, got: {stderr}"
    );
    assert!(
        !stderr.contains('\u{FFFD}'),
        "expected no U+FFFD replacement char, got: {stderr}"
    );
    assert!(
        stderr.contains("..."),
        "expected long snippet truncation marker, got: {stderr}"
    );
    Ok(())
}

#[test]
fn mismatch_on_empty_file_reports_empty_and_cursor_line() -> anyhow::Result<()> {
    let tmp = tempdir()?;
    let target = tmp.path().join("empty.txt");
    fs::write(&target, "")?;

    let patch = concat!(
        "*** Begin Patch\n",
        "*** Update File: empty.txt\n",
        "@@\n",
        "-anything\n",
        "+something\n",
        "*** End Patch"
    );
    let output = run_apply_patch(tmp.path(), patch)?;
    let stderr = stderr_text(&output);

    assert!(!output.status.success());
    assert!(
        stderr.contains("line 1"),
        "expected cursor line 1, got: {stderr}"
    );
    assert!(
        stderr.contains("empty"),
        "expected empty file notice, got: {stderr}"
    );
    Ok(())
}
