use std::num::NonZeroUsize;
use std::sync::Arc;

use anyhow::Result;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::test_codex::test_codex;
use omc_core::config::Config;
use omc_core::config::ConfigBuilder;
use omc_core::config::ConfigOverrides;
use omc_extension_api::ExtensionRegistryBuilder;
use omc_features::Feature;
use omc_skills_extension::SkillsExtensionConfig;
use omc_skills_extension::install;
use omc_utils_absolute_path::AbsolutePathBuf;

fn create_budget_fixture_skills(cwd: &std::path::Path, count: usize) -> Result<()> {
    let padding = "skill detail ".repeat(28);
    for i in 0..count {
        let dir = cwd.join(format!(".omc/skills/budget-{i:02}"));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("SKILL.md"),
            format!(
                "---\nname: budget-{i:02}\ndescription: BUDGET_HEAD_{i:02} {padding} BUDGET_TAIL_{i:02}\n---\n\nbody\n"
            ),
        )?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skill_catalog_includes_descriptions_deduplicates_by_name_and_truncates_agents_md_utf8()
-> Result<()> {
    let home = Arc::new(tempfile::TempDir::new()?);
    let workspace = tempfile::TempDir::new()?;
    let cwd = dunce::canonicalize(workspace.path())?;
    let cwd_abs = AbsolutePathBuf::from_absolute_path(&cwd)?;

    // Leave `omit_skill_descriptions` unset so the default feature state is exercised.
    std::fs::write(
        home.path().join("config.toml"),
        toml::to_string(&serde_json::json!({
            "projects": { cwd.to_string_lossy().as_ref(): { "trust_level": "trusted" } }
        }))?,
    )?;

    std::fs::create_dir_all(cwd.join(".git"))?;
    std::fs::create_dir_all(cwd.join(".omc/skills/shared-skill"))?;
    std::fs::create_dir_all(cwd.join(".agents/skills/shared-skill"))?;
    std::fs::create_dir_all(cwd.join(".agents/skills/agents-only"))?;
    std::fs::write(cwd.join(".omc/config.toml"), "")?;

    std::fs::write(
        cwd.join(".omc/skills/shared-skill/SKILL.md"),
        "---\nname: shared-skill\ndescription: OMC_SHARED_DESC_SENTINEL\n---\n\nomc body\n",
    )?;
    std::fs::write(
        cwd.join(".agents/skills/shared-skill/SKILL.md"),
        "---\nname: shared-skill\ndescription: AGENTS_SHARED_DESC_SENTINEL\n---\n\nagents body\n",
    )?;
    std::fs::write(
        cwd.join(".agents/skills/agents-only/SKILL.md"),
        "---\nname: agents-only\ndescription: AGENTS_ONLY_DESC_SENTINEL\n---\n\nagents only body\n",
    )?;

    // Place a 3-byte Chinese character starting at byte 32767 so it straddles the 32 KiB limit.
    let header = "中文头部规则\n";
    let padding_len = 32 * 1024 - 1 - header.len();
    let prefix = format!("{header}{}", "A".repeat(padding_len));
    assert_eq!(prefix.len(), 32 * 1024 - 1);
    let suffix = "中文跨界规则说明结尾SENTINEL";
    let agents_md = format!("{prefix}{suffix}");
    assert!(agents_md.len() > 32 * 1024);
    std::fs::write(cwd.join("AGENTS.md"), &agents_md)?;

    let loaded = ConfigBuilder::default()
        .codex_home(home.path().to_path_buf())
        .loader_overrides(omc_config::LoaderOverrides::without_managed_config_for_tests())
        .harness_overrides(ConfigOverrides {
            cwd: Some(cwd.clone()),
            ..Default::default()
        })
        .build()
        .await?;
    assert!(!loaded.features.enabled(Feature::OmitSkillDescriptions));
    assert_eq!(loaded.project_doc_max_bytes, 32 * 1024);

    let server = start_mock_server().await;
    let mock = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-skill-agents"),
            ev_assistant_message("msg-skill-agents", "done"),
            ev_completed("resp-skill-agents"),
        ]),
    )
    .await;

    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    install(&mut extensions, |config: &Config| SkillsExtensionConfig {
        include_instructions: true,
        omit_descriptions: config.features.enabled(Feature::OmitSkillDescriptions),
        max_context_tokens: config.skill_max_context_tokens,
        bundled_skills_enabled: false,
        cloud_skill_enabled: config.cloud_skill_enabled,
        catalog_layout: config.skill_catalog_layout,
        catalog_deltas_enabled: false,
    });

    let test = test_codex()
        .with_home(Arc::clone(&home))
        .with_extensions(Arc::new(extensions.build()))
        .with_config(move |config| {
            config.cwd = cwd_abs.clone();
            config.workspace_roots = vec![cwd_abs.clone()];
            config.config_layer_stack = loaded.config_layer_stack.clone();
            config.include_environment_context = false;
            config.include_permissions_instructions = false;
        })
        .build_with_auto_env(&server)
        .await?;
    test.submit_turn("inspect skills and AGENTS.md").await?;

    let request = mock.single_request();
    let developer_text = request.message_input_texts("developer").join("\n");
    let shared_lines: Vec<&str> = developer_text
        .lines()
        .filter(|line| line.starts_with("- shared-skill"))
        .collect();
    assert_eq!(
        shared_lines.len(),
        1,
        "expected exactly one shared-skill entry, got {shared_lines:?}\nfull developer:\n{developer_text}"
    );
    assert!(
        shared_lines[0].contains("OMC_SHARED_DESC_SENTINEL"),
        "expected .omc/skills description to win, got {:?}",
        shared_lines[0]
    );
    assert!(
        !developer_text.contains("AGENTS_SHARED_DESC_SENTINEL"),
        "expected .agents/skills duplicate to be excluded, got:\n{developer_text}"
    );
    assert!(
        developer_text.contains("AGENTS_ONLY_DESC_SENTINEL"),
        "expected default catalog to include descriptions for non-duplicate skills, got:\n{developer_text}"
    );

    let user_texts = request.message_input_texts("user");
    let agents_md_block = user_texts
        .iter()
        .find(|text| text.starts_with("# AGENTS.md instructions"))
        .expect("outbound AGENTS.md instructions user message");
    assert!(
        agents_md_block.contains("中文头部规则"),
        "expected Chinese header to be preserved"
    );
    assert!(
        !agents_md_block.contains('\u{FFFD}'),
        "truncated AGENTS.md must not contain U+FFFD replacement characters"
    );
    assert!(
        !agents_md_block.contains("跨界规则说明结尾SENTINEL"),
        "expected AGENTS.md suffix beyond 32 KiB to be truncated"
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skill_catalog_descriptions_respect_metadata_budget() -> Result<()> {
    const SKILL_COUNT: usize = 12;
    let home = Arc::new(tempfile::TempDir::new()?);
    let workspace = tempfile::TempDir::new()?;
    let cwd = dunce::canonicalize(workspace.path())?;
    let cwd_abs = AbsolutePathBuf::from_absolute_path(&cwd)?;

    std::fs::write(
        home.path().join("config.toml"),
        toml::to_string(&serde_json::json!({
            "projects": { cwd.to_string_lossy().as_ref(): { "trust_level": "trusted" } }
        }))?,
    )?;

    std::fs::create_dir_all(cwd.join(".git"))?;
    std::fs::create_dir_all(cwd.join(".omc"))?;
    std::fs::write(cwd.join(".omc/config.toml"), "")?;
    create_budget_fixture_skills(&cwd, SKILL_COUNT)?;

    let loaded = ConfigBuilder::default()
        .codex_home(home.path().to_path_buf())
        .loader_overrides(omc_config::LoaderOverrides::without_managed_config_for_tests())
        .harness_overrides(ConfigOverrides {
            cwd: Some(cwd.clone()),
            ..Default::default()
        })
        .build()
        .await?;

    let server = start_mock_server().await;
    let mock = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-skill-budget"),
            ev_assistant_message("msg-skill-budget", "done"),
            ev_completed("resp-skill-budget"),
        ]),
    )
    .await;

    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    install(&mut extensions, |config: &Config| SkillsExtensionConfig {
        include_instructions: true,
        omit_descriptions: config.features.enabled(Feature::OmitSkillDescriptions),
        max_context_tokens: config.skill_max_context_tokens,
        bundled_skills_enabled: false,
        cloud_skill_enabled: config.cloud_skill_enabled,
        catalog_layout: config.skill_catalog_layout,
        catalog_deltas_enabled: false,
    });

    let test = test_codex()
        .with_home(Arc::clone(&home))
        .with_extensions(Arc::new(extensions.build()))
        .with_config(move |config| {
            config.cwd = cwd_abs.clone();
            config.workspace_roots = vec![cwd_abs.clone()];
            config.config_layer_stack = loaded.config_layer_stack.clone();
            config.skill_max_context_tokens = NonZeroUsize::new(500);
            config.include_environment_context = false;
            config.include_permissions_instructions = false;
        })
        .build_with_auto_env(&server)
        .await?;
    test.submit_turn("inspect bounded skill catalog").await?;

    let developer_text = mock
        .single_request()
        .message_input_texts("developer")
        .join("\n");
    let heads_visible = (0..SKILL_COUNT)
        .filter(|i| developer_text.contains(&format!("BUDGET_HEAD_{i:02}")))
        .count();
    let tails_visible = (0..SKILL_COUNT)
        .filter(|i| developer_text.contains(&format!("BUDGET_TAIL_{i:02}")))
        .count();
    assert!(
        heads_visible > 0,
        "expected default skill catalog to include skill descriptions under budget, got 0\n{developer_text}"
    );
    assert!(
        tails_visible < SKILL_COUNT,
        "expected 500-token metadata budget to truncate long descriptions, got all {tails_visible} tails\n{developer_text}"
    );

    Ok(())
}
