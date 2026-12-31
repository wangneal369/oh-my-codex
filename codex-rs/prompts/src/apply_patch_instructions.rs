//! Purely replaces Codex-owned `apply_patch` guidance with general editing guidance.

/// Call only for Codex-owned prompt text; custom instructions must remain unchanged.
pub fn without_apply_patch_instructions(instructions: &str) -> String {
    let mut rendered = String::with_capacity(instructions.len());
    for line_with_ending in instructions.split_inclusive('\n') {
        let (body, ending) = match line_with_ending.strip_suffix('\n') {
            Some(without_lf) => match without_lf.strip_suffix('\r') {
                Some(without_crlf) => (without_crlf, "\r\n"),
                None => (without_lf, "\n"),
            },
            None => (line_with_ending, ""),
        };

        if body.starts_with("- Emit function calls to run terminal commands and apply patches.") {
            rendered.push_str(&body.replacen(
                "run terminal commands and apply patches.",
                "run terminal commands to inspect and edit files.",
                1,
            ));
        } else if body.starts_with(
            "- Use the `apply_patch` tool to edit files (NEVER try `applypatch` or `apply-patch`, only `apply_patch`):",
        ) {
            rendered.push_str(
                "- Edit files using the available shell or file-editing tools, keeping changes minimal and preserving existing formatting.",
            );
        } else if body
            .starts_with("- Do not waste tokens by re-reading files after calling `apply_patch` on them.")
        {
            rendered.push_str(&body.replacen(
                "after calling `apply_patch` on them.",
                "immediately after a successful edit.",
                1,
            ));
        } else if body.contains(
            "Similarly, if you've created or modified files using `apply_patch`, there's no need to tell users",
        ) {
            rendered.push_str(&body.replacen(
                "if you've created or modified files using `apply_patch`,",
                "if you've created or modified files,",
                1,
            ));
        } else {
            rendered.push_str(body);
        }

        rendered.push_str(ending);
    }
    rendered
}

#[cfg(test)]
#[path = "apply_patch_instructions_tests.rs"]
mod tests;
