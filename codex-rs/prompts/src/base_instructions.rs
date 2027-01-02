//! Single resolver for Codex-owned base instructions and tool-capability alignment.
//!
//! All Codex-owned base instruction rewrites (personality stripping, `update_plan` guidance
//! omission, and `apply_patch` guidance replacement) live here so prompt prose stays aligned
//! with the finalized `ToolRouter`, resume provenance checks, and token estimation.

use crate::ResolvedModelMessages;
use omc_protocol::models::BaseInstructions;
use omc_protocol::models::BaseInstructionsProvenance;
use omc_protocol::openai_models::ModelInfo;

const PERSONALITY_SECTION_HEADER: &str = "# Personality";

/// Effective tool exposure and catalog state governing Codex-owned base instruction rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectiveInstructionCapabilities {
    pub exposes_apply_patch: bool,
    pub exposes_update_plan: bool,
    pub model_catalog_present: bool,
}

impl EffectiveInstructionCapabilities {
    /// Derive capabilities from model metadata and config when no finalized `ToolRouter` exists yet.
    pub fn from_model_and_config(
        model_info: &ModelInfo,
        update_plan_enabled: bool,
        model_catalog_present: bool,
    ) -> Self {
        Self {
            exposes_apply_patch: model_info.apply_patch_tool_type.is_some(),
            exposes_update_plan: update_plan_enabled,
            model_catalog_present,
        }
    }

    /// Derive capabilities directly from a finalized `ToolRouter`'s exposed tools.
    pub fn from_tool_exposure(
        exposes_apply_patch: bool,
        exposes_update_plan: bool,
        model_catalog_present: bool,
    ) -> Self {
        Self {
            exposes_apply_patch,
            exposes_update_plan,
            model_catalog_present,
        }
    }
}

/// Deep resolver for Codex-owned base instructions.
pub struct BaseInstructionsResolver;

impl BaseInstructionsResolver {
    /// Render literal model instructions from captured model metadata, retaining missing-template warnings.
    pub fn render_raw(model_info: &ModelInfo) -> String {
        let template = ResolvedModelMessages::from_model(model_info).instructions_template();
        if template.is_none() {
            tracing::warn!(
                model = %model_info.slug,
                "Model has no instruction template; returning empty instructions."
            );
        }
        template.unwrap_or_default().to_owned()
    }

    /// Strip the top-level `# Personality` section from a Codex-owned base instruction template.
    pub fn strip_personality_section(instructions: &str) -> String {
        let mut section_start = None;
        let mut section_end = None;
        let mut offset = 0;

        for line_with_ending in instructions.split_inclusive('\n') {
            let line = match line_with_ending.strip_suffix('\n') {
                Some(line) => line.strip_suffix('\r').unwrap_or(line),
                None => line_with_ending,
            };
            if section_start.is_some() {
                if is_h1_heading(line) {
                    section_end = Some(offset);
                    break;
                }
            } else if line == PERSONALITY_SECTION_HEADER {
                section_start = Some(offset);
            }
            offset += line_with_ending.len();
        }

        let Some(section_start) = section_start else {
            return instructions.to_owned();
        };
        let section_end = section_end.unwrap_or(instructions.len());
        let mut text = String::with_capacity(instructions.len() - (section_end - section_start));
        text.push_str(&instructions[..section_start]);
        text.push_str(&instructions[section_end..]);
        text
    }

    /// Omit checklist-tool (`update_plan`) guidance from Codex-owned prompt text.
    /// Call only for Codex-owned prompt text; custom instructions must remain unchanged.
    pub fn strip_update_plan_guidance(instructions: &str) -> String {
        let lines = instructions.split_inclusive('\n').collect::<Vec<_>>();
        let mut rendered = String::with_capacity(instructions.len());
        let mut index = 0;
        while index < lines.len() {
            let line = lines[index].trim_end();
            if matches!(
                line,
                "## Planning"
                    | "## `update_plan`"
                    | "## Plan tool"
                    | "## Plan Mode vs update_plan tool"
            ) {
                let end = (index + 1..lines.len())
                    .find(|&next| lines[next].starts_with("# ") || lines[next].starts_with("## "))
                    .unwrap_or(lines.len());
                let is_checklist_section = line != "## Planning"
                    || lines[index..end].iter().any(|line| {
                        line.starts_with("You have access to an `update_plan` tool")
                            || line.starts_with("When `update_plan` is available, follow this section")
                    });
                if is_checklist_section {
                    index = end;
                    continue;
                }
            }

            if line == "Progress visibility:"
                && lines
                    .get(index + 1)
                    .is_some_and(|line| line.starts_with("If update_plan is available"))
            {
                index += 2;
                if lines.get(index).is_some_and(|line| line.trim().is_empty()) {
                    index += 1;
                }
                continue;
            }

            if line.starts_with("- Use the plan tool ")
                || line.starts_with("- If you create a checklist or task list,")
            {
                index += 1;
                while index < lines.len()
                    && (lines[index].starts_with(' ') || lines[index].starts_with('\t'))
                {
                    index += 1;
                }
                continue;
            }

            rendered.push_str(lines[index]);
            index += 1;
        }
        rendered
    }

    /// Render Codex-owned base instruction text for the effective tool capabilities.
    pub fn render_for_capabilities(
        instructions: &str,
        capabilities: EffectiveInstructionCapabilities,
    ) -> String {
        let mut text = if !capabilities.exposes_update_plan && !capabilities.model_catalog_present {
            Self::strip_update_plan_guidance(instructions)
        } else {
            instructions.to_owned()
        };
        if !capabilities.exposes_apply_patch {
            text = replace_apply_patch_guidance(&text);
        }
        text
    }

    /// Render a model's Codex-owned base instructions for the given capabilities.
    pub fn resolve_model_instructions(
        model_info: &ModelInfo,
        capabilities: EffectiveInstructionCapabilities,
    ) -> String {
        let raw = Self::render_raw(model_info);
        Self::render_for_capabilities(&raw, capabilities)
    }

    /// Render a request copy of [`BaseInstructions`] without mutating custom instructions.
    pub fn resolve(
        instructions: &BaseInstructions,
        capabilities: EffectiveInstructionCapabilities,
    ) -> BaseInstructions {
        if matches!(
            instructions.provenance,
            Some(BaseInstructionsProvenance::Model { .. })
        ) {
            BaseInstructions {
                text: Self::render_for_capabilities(&instructions.text, capabilities),
                provenance: instructions.provenance.clone(),
            }
        } else {
            instructions.clone()
        }
    }

    /// Return whether persisted instruction text matches the model's raw or capability-rendered
    /// default template (preserving `Model` provenance across resumes for Synthetic Fallback Models).
    pub fn matches_model_default(
        text: &str,
        model_info: &ModelInfo,
        capabilities: EffectiveInstructionCapabilities,
    ) -> bool {
        let raw = Self::render_raw(model_info);
        text == raw || text == Self::render_for_capabilities(&raw, capabilities)
    }
}

/// Renders raw model instructions from captured metadata.
pub fn render_model_instructions(model_info: &ModelInfo) -> String {
    BaseInstructionsResolver::render_raw(model_info)
}

fn replace_apply_patch_guidance(instructions: &str) -> String {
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

fn is_h1_heading(line: &str) -> bool {
    let Some(rest) = line.strip_prefix('#') else {
        return false;
    };
    rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t')
}

#[cfg(test)]
#[path = "base_instructions_tests.rs"]
mod tests;
