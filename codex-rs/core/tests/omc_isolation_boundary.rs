use std::sync::Arc;

use anyhow::Result;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::skip_if_wine_exec;
use core_test_support::test_codex::test_codex;
use omc_core::config::Config;
use omc_core::config::ConfigBuilder;
use omc_core::config::ConfigOverrides;
use omc_extension_api::ExtensionRegistryBuilder;
use omc_skills_extension::SkillsExtensionConfig;
use omc_skills_extension::install;
use omc_utils_absolute_path::AbsolutePathBuf;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn omc_isolation_boundary_loads_omc_and_agents_and_ignores_codex() -> Result<()> {
    skip_if_wine_exec!(
        Ok(()),
        "skill paths require matching host and executor path conventions"
    );
    skip_if_no_network!(Ok(()));

    let home = Arc::new(tempfile::TempDir::new()?);
    let workspace = tempfile::TempDir::new()?;
    let cwd = dunce::canonicalize(workspace.path())?;
    let cwd_abs = AbsolutePathBuf::from_absolute_path(&cwd)?;
    let home_abs = AbsolutePathBuf::from_absolute_path(home.path())?;

    // Unpack bundled system skills into the isolated OMC home.
    omc_skills::install_system_skills(&home_abs)?;
    assert!(
        !home.path().join("skills/.system/imagegen").exists(),
        "imagegen must not be unpacked into OMC_HOME"
    );

    // Trust the workspace in $OMC_HOME/config.toml and enable hooks.
    std::fs::write(
        home.path().join("config.toml"),
        toml::to_string(&serde_json::json!({
            "features": { "codex_hooks": true },
            "projects": { cwd.to_string_lossy().as_ref(): { "trust_level": "trusted" } }
        }))?,
    )?;

    // Initialize workspace with .git, .omc, .agents, and .codex fixtures.
    std::fs::create_dir_all(cwd.join(".git"))?;
    std::fs::create_dir_all(cwd.join(".omc/skills/omc-skill"))?;
    std::fs::create_dir_all(cwd.join(".omc/agents"))?;
    std::fs::create_dir_all(cwd.join(".agents/skills/agents-skill"))?;
    std::fs::create_dir_all(cwd.join(".codex/skills/codex-skill"))?;
    std::fs::create_dir_all(cwd.join(".codex/agents"))?;

    std::fs::write(
        cwd.join(".omc/config.toml"),
        "[agents.omc_config_role]\ndescription = \"OMC config role\"\n",
    )?;
    std::fs::write(
        cwd.join(".codex/config.toml"),
        "[agents.codex_config_role]\ndescription = \"Codex config role\"\n",
    )?;
    std::fs::write(
        cwd.join(".omc/agents/omc_role.toml"),
        "name = \"omc_role\"\ndescription = \"OMC file role\"\ndeveloper_instructions = \"omc\"\n",
    )?;
    std::fs::write(
        cwd.join(".codex/agents/codex_role.toml"),
        "name = \"codex_role\"\ndescription = \"Codex file role\"\ndeveloper_instructions = \"codex\"\n",
    )?;
    std::fs::write(
        cwd.join(".omc/hooks.json"),
        serde_json::to_string(&serde_json::json!({
            "hooks": {
                "SessionStart": [{
                    "hooks": [{ "type": "command", "command": "echo omc-hook-sentinel" }]
                }]
            }
        }))?,
    )?;
    std::fs::write(
        cwd.join(".codex/hooks.json"),
        serde_json::to_string(&serde_json::json!({
            "hooks": {
                "SessionStart": [{
                    "hooks": [{ "type": "command", "command": "echo codex-hook-sentinel" }]
                }]
            }
        }))?,
    )?;
    std::fs::write(
        cwd.join(".omc/skills/omc-skill/SKILL.md"),
        "---\nname: omc-skill\ndescription: OMC project skill\n---\n\nomc body\n",
    )?;
    std::fs::write(
        cwd.join(".agents/skills/agents-skill/SKILL.md"),
        "---\nname: agents-skill\ndescription: Shared agents skill\n---\n\nagents body\n",
    )?;
    std::fs::write(
        cwd.join(".codex/skills/codex-skill/SKILL.md"),
        "---\nname: codex-skill\ndescription: Native codex skill\n---\n\ncodex body\n",
    )?;

    // 1. Verify ConfigBuilder loads .omc agents & hooks while ignoring .codex.
    let loaded = ConfigBuilder::default()
        .codex_home(home.path().to_path_buf())
        .loader_overrides(omc_config::LoaderOverrides::without_managed_config_for_tests())
        .harness_overrides(ConfigOverrides {
            cwd: Some(cwd.clone()),
            ..Default::default()
        })
        .build()
        .await?;
    assert!(
        loaded.agent_roles.contains_key("omc_role"),
        "expected omc_role in agent_roles {:?}; warnings={:?}",
        loaded.agent_roles.keys().collect::<Vec<_>>(),
        loaded.startup_warnings
    );
    assert!(
        loaded.agent_roles.contains_key("omc_config_role"),
        "expected omc_config_role in agent_roles {:?}; warnings={:?}",
        loaded.agent_roles.keys().collect::<Vec<_>>(),
        loaded.startup_warnings
    );
    assert!(!loaded.agent_roles.contains_key("codex_role"));
    assert!(!loaded.agent_roles.contains_key("codex_config_role"));

    let listed_hooks = omc_hooks::list_hooks(omc_hooks::HooksConfig {
        feature_enabled: true,
        config_layer_stack: Some(loaded.config_layer_stack.clone()),
        ..omc_hooks::HooksConfig::default()
    });
    let hook_sources: Vec<String> = listed_hooks
        .hooks
        .iter()
        .map(|entry| entry.source_path.display().to_string())
        .collect();
    assert!(
        hook_sources
            .iter()
            .any(|path| path.contains(".omc") && path.ends_with("hooks.json")),
        "expected .omc/hooks.json to be discovered, got {hook_sources:?}"
    );
    assert!(
        !hook_sources.iter().any(|path| path.contains(".codex")),
        "expected .codex/hooks.json to be ignored, got {hook_sources:?}"
    );

    // 2. Verify end-to-end prompt skill catalog contains .omc, .agents, and bundled skills
    // without imagegen or .codex leakage.
    let server = start_mock_server().await;
    let mock = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("isolation-resp"),
            ev_assistant_message("isolation-msg", "done"),
            ev_completed("isolation-resp"),
        ]),
    )
    .await;
    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    install(&mut extensions, |config: &Config| SkillsExtensionConfig {
        include_instructions: true,
        omit_descriptions: false,
        max_context_tokens: config.skill_max_context_tokens,
        bundled_skills_enabled: true,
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
        })
        .build_with_auto_env(&server)
        .await?;
    test.submit_turn("inspect available skills").await?;

    let developer_text = mock
        .single_request()
        .message_input_texts("developer")
        .join("\n");
    assert!(
        developer_text.contains("omc-skill"),
        "expected .omc/skills/omc-skill in prompt catalog, got:\n{developer_text}"
    );
    assert!(
        developer_text.contains("agents-skill"),
        "expected .agents/skills/agents-skill in prompt catalog, got:\n{developer_text}"
    );
    assert!(
        !developer_text.contains("codex-skill"),
        "expected .codex/skills/codex-skill to be ignored, got:\n{developer_text}"
    );
    assert!(
        !developer_text.contains("imagegen"),
        "expected imagegen system skill to be absent, got:\n{developer_text}"
    );
    assert!(
        !developer_text.contains("image_gen"),
        "expected image_gen not to be advertised, got:\n{developer_text}"
    );
    assert!(
        developer_text.contains("$OMC_HOME/skills"),
        "expected skill-installer to target $OMC_HOME/skills, got:\n{developer_text}"
    );
    assert!(
        !developer_text.contains("$CODEX_HOME"),
        "expected no $CODEX_HOME in skill catalog, got:\n{developer_text}"
    );

    Ok(())
}
