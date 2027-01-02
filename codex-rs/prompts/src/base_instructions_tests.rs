//! Covers unified base-instruction resolution, capability alignment, and resume provenance matching.

use super::*;
use omc_protocol::openai_models::ApplyPatchToolType;
use omc_protocol::openai_models::AsyncCompactionMessages;
use omc_protocol::openai_models::ConfigShellToolType;
use omc_protocol::openai_models::ModelMessages;
use omc_protocol::openai_models::ModelVisibility;
use omc_protocol::openai_models::TruncationPolicyConfig;
use pretty_assertions::assert_eq;

fn test_model(model_messages: Option<ModelMessages>) -> ModelInfo {
    ModelInfo {
        slug: "test-model".to_string(),
        display_name: "Test Model".to_string(),
        description: None,
        default_reasoning_level: None,
        supported_reasoning_levels: vec![],
        shell_type: ConfigShellToolType::UnifiedExec,
        visibility: ModelVisibility::List,
        supported_in_api: true,
        priority: 1,
        additional_speed_tiers: vec![],
        service_tiers: vec![],
        default_service_tier: None,
        available_access_programs: None,
        availability_nux: None,
        upgrade: None,
        model_messages,
        skill_catalog_layout: None,
        defer_skill_tools: None,
        short_skill_tool_descriptions: None,
        include_skills_usage_instructions: false,
        include_plugin_usage_instructions: false,
        include_apps_usage_instructions: false,
        supports_reasoning_summary_parameter: true,
        default_reasoning_summary: Default::default(),
        support_verbosity: false,
        default_verbosity: None,
        apply_patch_tool_type: None,
        web_search_tool_type: Default::default(),
        truncation_policy: TruncationPolicyConfig::bytes(/*limit*/ 10_000),
        supports_image_detail_original: false,
        context_window: None,
        max_context_window: None,
        auto_compact_token_limit: None,
        comp_hash: None,
        effective_context_window_percent: 95,
        experimental_supported_tools: vec![],
        input_modalities: vec![],
        supports_search_tool: false,
        deferred_message_user_tools: false,
        defer_environment_context: false,
        supports_experimental_context: false,
        use_responses_lite: false,
        supports_reasoning_effort_updates: false,
        guardian: None,
        node_repl_auto_review_required: false,
        node_repl_disabled: false,
        auto_review_model_override: None,
        model_specialty: None,
        tool_mode: None,
        multi_agent_version: None,
        multi_agent_reasoning_effort: None,
        multi_agent_tools_in_code_mode: None,
        code_mode_all_tools_schema: None,
        compress_skill_paths: None,
        model_etag: None,
        pathless_host_skills: None,
        injected_additional_context_keys: None,
    }
}

#[test]
fn async_compaction_framing_requires_two_usable_literal_messages() {
    let at_limit = "é".repeat(256);
    let over_limit = "é".repeat(257);
    let before = "  {{ literal }}\n";
    for (start, end, expected) in [
        (
            Some(before),
            Some(at_limit.as_str()),
            Some((before, at_limit.as_str())),
        ),
        (None, Some("continue"), None),
        (Some(before), None, None),
        (Some(" \n"), Some("continue"), None),
        (Some(before), Some(""), None),
        (Some(over_limit.as_str()), Some("continue"), None),
        (Some(before), Some(over_limit.as_str()), None),
    ] {
        let model = test_model(Some(ModelMessages {
            async_compaction: Some(AsyncCompactionMessages {
                before_suffix: start.map(Into::into),
                after_suffix: end.map(Into::into),
            }),
            ..Default::default()
        }));
        assert_eq!(
            ResolvedModelMessages::from_model(&model).async_compaction_framing(),
            expected
        );
    }
}

#[test]
fn renders_literal_templates() {
    let template = "Hello {{ personality }}\n\n# Personality\n\nFixed instructions";
    let model = test_model(Some(ModelMessages {
        instructions_template: Some(template.into()),
        ..Default::default()
    }));
    assert_eq!(
        (
            ResolvedModelMessages::from_model(&model).instructions_template(),
            render_model_instructions(&model)
        ),
        (Some(template), template.to_string()),
    );
}

#[test]
fn missing_and_empty_templates_render_empty_but_retain_presence() {
    for (messages, template) in [
        (None, None),
        (Some(ModelMessages::default()), None),
        (
            Some(ModelMessages {
                instructions_template: Some("".into()),
                ..Default::default()
            }),
            Some(""),
        ),
    ] {
        let model = test_model(messages);
        assert_eq!(
            (
                render_model_instructions(&model),
                ResolvedModelMessages::from_model(&model).instructions_template()
            ),
            (String::new(), template),
        );
    }
}

#[test]
fn intelligent_ui_requires_a_complete_nonblank_guide_within_the_byte_limit() {
    // A multibyte string distinguishes a UTF-8 byte budget from a character count.
    let at_limit = "é".repeat(16 * 1024);
    for (guide, expected) in [
        (at_limit.clone(), Some(at_limit.as_str())),
        (format!("{at_limit}x"), None),
        ("  \n".to_string(), None),
    ] {
        let model = test_model(Some(ModelMessages {
            intelligent_ui_instructions: Some(guide.into()),
            ..Default::default()
        }));
        let messages = ResolvedModelMessages::from_model(&model);
        assert_eq!(
            messages
                .intelligent_ui_instructions()
                .map(omc_utils_cached_str::CodexCachedStr::as_str),
            expected
        );
    }
}

#[test]
fn disabled_apply_patch_replaces_guidance_and_preserves_crlf() {
    let instructions = "\
- Emit function calls to run terminal commands and apply patches. Depending on how this specific run is configured, you can request that these function calls be escalated to the user for approval before running. More on this in the \"Sandbox and approvals\" section.
- Use the `apply_patch` tool to edit files (NEVER try `applypatch` or `apply-patch`, only `apply_patch`): {\"command\":[\"apply_patch\",\"*** Begin Patch\\\\n*** Update File: path/to/file.py\\\\n@@ def example():\\\\n- pass\\\\n+ return 123\\\\n*** End Patch\"]}
- Do not waste tokens by re-reading files after calling `apply_patch` on them. The tool call will fail if it didn't work. The same goes for making folders, deleting folders, etc.
Similarly, if you've created or modified files using `apply_patch`, there's no need to tell users to \"save the file\" or \"copy the code into a file\"—just reference the file path.
";
    let rendered = BaseInstructionsResolver::render_for_capabilities(
        instructions,
        EffectiveInstructionCapabilities::from_tool_exposure(
            /*exposes_apply_patch*/ false,
            /*exposes_update_plan*/ true,
            /*model_catalog_present*/ false,
        ),
    );
    assert!(!rendered.contains("apply_patch"));
    assert!(!rendered.contains("applypatch"));
    assert!(!rendered.contains("apply-patch"));
    assert!(!rendered.contains("apply patches"));

    let crlf = "- Emit function calls to run terminal commands and apply patches. More later.\r\n- Use the `apply_patch` tool to edit files (NEVER try `applypatch` or `apply-patch`, only `apply_patch`): example\r\n- Custom note mentioning apply_patch remains intact.\r\n";
    let rendered_crlf = BaseInstructionsResolver::render_for_capabilities(
        crlf,
        EffectiveInstructionCapabilities::from_tool_exposure(
            /*exposes_apply_patch*/ false,
            /*exposes_update_plan*/ true,
            /*model_catalog_present*/ false,
        ),
    );
    assert_eq!(
        rendered_crlf,
        "- Emit function calls to run terminal commands to inspect and edit files. More later.\r\n- Edit files using the available shell or file-editing tools, keeping changes minimal and preserving existing formatting.\r\n- Custom note mentioning apply_patch remains intact.\r\n"
    );
}

#[test]
fn disabled_update_plan_omits_checklist_sections_only() {
    let instructions = "Before.\n\n## Planning\nYou have access to an `update_plan` tool which tracks steps.\n\n### Examples\nKeep steps current.\n\n## Work\nImplement.\n\n## `update_plan`\nUpdate the checklist.\n\n# Next\n## Planning\nDiscuss architecture and inspect update_plan before editing.\n";
    assert_eq!(
        BaseInstructionsResolver::strip_update_plan_guidance(instructions),
        "Before.\n\n## Work\nImplement.\n\n# Next\n## Planning\nDiscuss architecture and inspect update_plan before editing.\n",
    );

    let legacy = "# Plan Mode\nKeep planning.\n\n## Plan Mode vs update_plan tool\nThe tools are separate.\n\n## Execution\nDo not edit.\n\n## Plan tool\nWhen using the planning tool:\n- Update steps.\n";
    assert_eq!(
        BaseInstructionsResolver::strip_update_plan_guidance(legacy),
        "# Plan Mode\nKeep planning.\n\n## Execution\nDo not edit.\n\n",
    );

    let items = "Keep working.\n- Use the plan tool to explain the work\n    - Skip simple tasks.\n    - Keep steps current.\n- Explain discoveries.\n- If you create a checklist or task list, update its statuses.\n\nProgress visibility:\nIf update_plan is available, use it for complex work.\n\nCompletion:\nVerify the result.\n";
    assert_eq!(
        BaseInstructionsResolver::strip_update_plan_guidance(items),
        "Keep working.\n- Explain discoveries.\n\nCompletion:\nVerify the result.\n",
    );
}

#[test]
fn tool_exposure_overrides_model_metadata_and_preserves_custom_provenance() {
    let template = "- Use the `apply_patch` tool to edit files (NEVER try `applypatch` or `apply-patch`, only `apply_patch`): example\n## `update_plan`\nTrack work.\n";
    let mut model = test_model(Some(ModelMessages {
        instructions_template: Some(template.into()),
        ..Default::default()
    }));
    // Model supports apply_patch, but ToolPolicy stripped both apply_patch and update_plan.
    model.apply_patch_tool_type = Some(ApplyPatchToolType::Freeform);
    let restricted_caps = EffectiveInstructionCapabilities::from_tool_exposure(
        /*exposes_apply_patch*/ false,
        /*exposes_update_plan*/ false,
        /*model_catalog_present*/ false,
    );

    let model_owned = BaseInstructions {
        text: template.to_string(),
        provenance: Some(BaseInstructionsProvenance::Model {
            model: model.slug.clone(),
        }),
    };
    let resolved_model = BaseInstructionsResolver::resolve(&model_owned, restricted_caps);
    assert!(!resolved_model.text.contains("apply_patch"));
    assert!(!resolved_model.text.contains("update_plan"));

    let custom = BaseInstructions {
        text: template.to_string(),
        provenance: Some(BaseInstructionsProvenance::Custom),
    };
    assert_eq!(
        BaseInstructionsResolver::resolve(&custom, restricted_caps),
        custom
    );
}

#[test]
fn resume_provenance_matches_both_raw_and_stripped_synthetic_fallback_instructions() {
    let template = "- Emit function calls to run terminal commands and apply patches.\n- Use the `apply_patch` tool to edit files (NEVER try `applypatch` or `apply-patch`, only `apply_patch`): example\n";
    let model = test_model(Some(ModelMessages {
        instructions_template: Some(template.into()),
        ..Default::default()
    }));
    let caps = EffectiveInstructionCapabilities::from_model_and_config(
        &model,
        /*update_plan_enabled*/ true,
        /*model_catalog_present*/ false,
    );
    let stripped = BaseInstructionsResolver::resolve_model_instructions(&model, caps);
    assert_ne!(stripped, template);
    assert!(BaseInstructionsResolver::matches_model_default(
        template, &model, caps
    ));
    assert!(BaseInstructionsResolver::matches_model_default(
        &stripped, &model, caps
    ));
    assert!(!BaseInstructionsResolver::matches_model_default(
        "Custom user prompt",
        &model,
        caps
    ));
}

#[test]
fn strips_personality_section_until_next_h1() {
    let input = "# Intro\nKeep.\n# Personality\nBe friendly.\n## Sub\nDrop me.\n# Rules\nStay.\n";
    assert_eq!(
        BaseInstructionsResolver::strip_personality_section(input),
        "# Intro\nKeep.\n# Rules\nStay.\n"
    );
}
