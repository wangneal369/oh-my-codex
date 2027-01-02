//! Verify that remote lifecycle requests use workspace roots owned by the server.

use super::*;
use crate::legacy_core::config::ConfigBuilder;
use crate::legacy_core::config::ConfigOverrides;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn thread_start_preserves_foreign_workspace_and_writable_roots() -> Result<()> {
    use omc_protocol::permissions::FileSystemAccessMode;
    use omc_protocol::permissions::FileSystemSandboxEntry;
    let temp = tempfile::tempdir()?;
    let config = ConfigBuilder::default()
        .codex_home(temp.path().to_path_buf())
        .build()
        .await?;
    let (cwd, workspace, writable) = if cfg!(windows) {
        ("/repo", "/workspaces/shared", "/output")
    } else {
        (r"D:\repo", r"D:\workspaces\shared", r"E:\output")
    };
    let id = ThreadId::new();
    let response = serde_json::from_value(serde_json::json!({
        "thread": {
            "id": id, "sessionId": id, "preview": "", "ephemeral": false,
            "modelProvider": "openai", "createdAt": 0, "updatedAt": 0,
            "status": { "type": "idle" }, "cwd": cwd, "cliVersion": "test",
            "source": "cli", "turns": []
        },
        "cwd": cwd, "model": "model", "modelProvider": "openai",
        "approvalPolicy": "on-request", "approvalsReviewer": "user",
        "runtimeWorkspaceRoots": [workspace],
        "sandbox": { "type": "workspaceWrite", "writableRoots": [writable] }
    }))?;
    let path_uri = |text: &str| PathUri::try_from(LegacyAppPathString::from_string(text));
    let (started, _) = started_thread_from_start_response(
        response,
        &crate::test_support::client_settings(&config),
        &config,
        path_uri(cwd)?,
    )
    .await?;
    assert_eq!(started.session.cwd, path_uri(cwd)?);
    assert_eq!(
        started.session.runtime_workspace_roots,
        vec![path_uri(workspace)?]
    );
    let (mut chat, _sender, _events, _commands) =
        crate::chatwidget::tests::helpers::make_chatwidget_manual_with_sender().await;
    chat.handle_thread_session(started.session);
    let policy = chat.config_ref().permissions.file_system_sandbox_policy();
    for root in [workspace, writable] {
        assert!(policy.entries.contains(&FileSystemSandboxEntry::new(
            path_uri(root)?.into(),
            FileSystemAccessMode::Write,
        )));
    }
    Ok(())
}

#[tokio::test]
async fn embedded_start_with_profile_confirms_added_directories() -> Result<()> {
    let server_home = tempfile::tempdir()?;
    let workspace = tempfile::tempdir()?;
    let cwd = AbsolutePathBuf::from_absolute_path(workspace.path().canonicalize()?)?;
    let extra_root = cwd.join("shared");
    std::fs::create_dir(extra_root.as_path())?;
    let server_config = ConfigBuilder::default()
        .codex_home(server_home.path().to_path_buf())
        .harness_overrides(ConfigOverrides {
            cwd: Some(cwd.to_path_buf()),
            ..Default::default()
        })
        .build()
        .await?;
    let local_settings = crate::test_support::client_settings(&server_config);
    let mut app_server = crate::start_embedded_app_server_for_picker(&server_config).await?;
    let mut choices = StartupLaunchChoices::default();
    let added = server_config
        .cwd
        .join(if cfg!(unix) { "shared\tfiles" } else { "shared files" });
    std::fs::create_dir(added.as_path())?;
    choices.additional_dirs = vec![added.to_path_buf()];
    let (selected, _) = app_server
        .start_thread_with_environment(
            crate::session_start::SessionStartConfig {
                local_settings: &local_settings,
                config: &server_config,
            },
            crate::app_server_session::ThreadStartChoices::Launch(&choices),
            /*session_start_source*/ None,
            /*remote_cwd_override*/ None,
            Some(&PermissionProfileSelection {
                profile_id: ":read-only".into(),
                approval_policy: None,
                approvals_reviewer: None,
                display_label: "Read Only".into(),
            }),
            CloudThreadStart::Project(None),
        )
        .await?;
    assert_eq!(
        selected.session.permission_profile,
        PermissionProfile::read_only()
    );
    assert_eq!(
        selected.session.runtime_workspace_roots,
        vec![server_config.cwd.clone().into(), added.into()]
    );
    let missing = confirm_added_directories(&selected.session, &[extra_root.to_path_buf()])
        .unwrap_err()
        .to_string()
        .replace(&extra_root.display().to_string(), "<DIR>");
    insta::assert_snapshot!(missing, @"The app server did not confirm --add-dir <DIR>.");
    app_server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn embedded_lifecycle_requests_preserve_constrained_profile_and_workspace_roots() -> Result<()>
{
    let home = tempfile::tempdir()?;
    let requirements = home.path().join("requirements.toml");
    std::fs::write(
        &requirements,
        r#"allowed_sandbox_modes = ["read-only", "workspace-write"]"#,
    )?;
    std::fs::write(
        home.path().join("config.toml"),
        r#"
default_permissions = "dev"
approval_policy = "on-request"
[permissions.dev.filesystem]
":root" = "write"
":workspace_roots" = "deny"
"#,
    )?;
    let overrides = ConfigOverrides {
        default_permissions: Some("dev".into()),
        additional_writable_roots: vec![home.path().to_path_buf()],
        ..Default::default()
    };
    let config = ConfigBuilder::default()
        .codex_home(home.path().to_path_buf())
        .loader_overrides(omc_config::LoaderOverrides {
            system_requirements_path: Some(requirements),
            ..omc_config::LoaderOverrides::without_managed_config_for_tests()
        })
        .harness_overrides(overrides.clone())
        .build()
        .await?;
    let expected = Some(LegacyAppPathString::from_abs_paths(&config.workspace_roots));
    assert_eq!(config.permissions.active_permission_profile(), None);
    let thread_id = ThreadId::new();
    let start = thread_start_params_from_config(
        crate::app_server_session::LaunchOverrides::for_session(&config),
        &config,
        /*remote_cwd_override*/ None,
        /*session_start_source*/ None,
    );
    let resume = thread_resume_params_from_config(
        crate::app_server_session::LaunchOverrides::for_session(&config),
        config.clone(),
        thread_id,
        ResumeModelSettings::RestoreFromThread,
        crate::resume_permissions::ResumePermissions::from_overrides(&config, &overrides),
    );
    let fork = thread_fork_params_from_config(
        crate::app_server_session::LaunchOverrides::for_session(&config),
        config,
        thread_id,
    );
    for (sandbox, permissions) in [
        (start.sandbox, start.permissions),
        (resume.sandbox, resume.permissions),
        (fork.sandbox, fork.permissions),
    ] {
        assert_eq!((sandbox, permissions.as_deref()), (None, Some("dev")));
    }
    assert_eq!(
        [
            start.runtime_workspace_roots,
            resume.runtime_workspace_roots,
            fork.runtime_workspace_roots
        ],
        [expected.clone(), None, expected]
    );
    Ok(())
}
