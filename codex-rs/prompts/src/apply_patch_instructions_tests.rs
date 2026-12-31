//! Checks that filtering replaces Codex-owned apply_patch guidance with general editing guidance.

use super::without_apply_patch_instructions;
use pretty_assertions::assert_eq;

#[test]
fn disabled_replaces_default_apply_patch_guidance_with_general_editing() {
    let instructions = "\
- Emit function calls to run terminal commands and apply patches. Depending on how this specific run is configured, you can request that these function calls be escalated to the user for approval before running. More on this in the \"Sandbox and approvals\" section.
- Use the `apply_patch` tool to edit files (NEVER try `applypatch` or `apply-patch`, only `apply_patch`): {\"command\":[\"apply_patch\",\"*** Begin Patch\\\\n*** Update File: path/to/file.py\\\\n@@ def example():\\\\n- pass\\\\n+ return 123\\\\n*** End Patch\"]}
- Do not waste tokens by re-reading files after calling `apply_patch` on them. The tool call will fail if it didn't work. The same goes for making folders, deleting folders, etc.
Similarly, if you've created or modified files using `apply_patch`, there's no need to tell users to \"save the file\" or \"copy the code into a file\"—just reference the file path.
";

    let rendered = without_apply_patch_instructions(instructions);

    assert_eq!(
        rendered,
        "\
- Emit function calls to run terminal commands to inspect and edit files. Depending on how this specific run is configured, you can request that these function calls be escalated to the user for approval before running. More on this in the \"Sandbox and approvals\" section.
- Edit files using the available shell or file-editing tools, keeping changes minimal and preserving existing formatting.
- Do not waste tokens by re-reading files immediately after a successful edit. The tool call will fail if it didn't work. The same goes for making folders, deleting folders, etc.
Similarly, if you've created or modified files, there's no need to tell users to \"save the file\" or \"copy the code into a file\"—just reference the file path.
"
    );
    assert!(!rendered.contains("apply_patch"));
    assert!(!rendered.contains("applypatch"));
    assert!(!rendered.contains("apply-patch"));
    assert!(!rendered.contains("apply patches"));
}

#[test]
fn disabled_preserves_crlf_line_endings_and_unrelated_text() {
    let instructions = "- Emit function calls to run terminal commands and apply patches. More later.\r\n- Use the `apply_patch` tool to edit files (NEVER try `applypatch` or `apply-patch`, only `apply_patch`): example\r\n- Custom note mentioning apply_patch remains intact.\r\n";

    let rendered = without_apply_patch_instructions(instructions);

    assert_eq!(
        rendered,
        "- Emit function calls to run terminal commands to inspect and edit files. More later.\r\n- Edit files using the available shell or file-editing tools, keeping changes minimal and preserving existing formatting.\r\n- Custom note mentioning apply_patch remains intact.\r\n"
    );
}
