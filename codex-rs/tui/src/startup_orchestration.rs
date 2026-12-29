//! Orchestrates startup while the provisional composer owns terminal input.
//!
//! Lightweight validation runs before acquiring the terminal. Once the draft is visible, slow
//! configuration and app-server initialization remain responsive to safe local editing.

use super::*;

pub(super) fn build_tui_otel_provider(
    config: &Config,
    analytics_enabled: Option<bool>,
) -> std::result::Result<Option<codex_otel::OtelProvider>, Box<dyn std::error::Error>> {
    // The shared initializer reads consent from Config. Keep the embedded server's copy intact.
    let mut config = std::borrow::Cow::Borrowed(config);
    if config.analytics_enabled != analytics_enabled {
        config.to_mut().analytics_enabled = analytics_enabled;
    }
    codex_app_server_client::build_otel_provider(
        &config,
        env!("CARGO_PKG_VERSION"),
        /*service_name_override*/ None,
        /*default_analytics_enabled*/ true,
    )
}

// Preserve embedded storage failures so the CLI can show diagnostic guidance.
fn startup_io_error(err: color_eyre::Report) -> std::io::Error {
    err.downcast::<std::io::Error>()
        .unwrap_or_else(|err| std::io::Error::other(err.to_string()))
}

pub(super) async fn prepare_oss_provider(
    tui: &mut Tui,
    config: &Config,
    provider_id: &str,
) -> std::io::Result<()> {
    tui.with_restored(tui::TerminalHandoff::Restore, || async {
        // Provider setup can print progress or block in an external downloader.
        // Restore ordinary signal handling so Ctrl+C can interrupt that process.
        crossterm::terminal::disable_raw_mode()?;
        ensure_oss_provider_ready(
            provider_id,
            config.model_providers.get(provider_id),
            config.model.as_deref(),
            config.http_client_factory(),
        )
        .await
    })
    .await
}

// These targets log raw upgrade headers, signaling data, messages, or reversible frame hex.
// Filter before *all* TUI log sinks: marking individual headers sensitive cannot redact bytes.
fn safe_to_log(metadata: &tracing::Metadata<'_>) -> bool {
    !matches!(
        (*metadata.level(), metadata.target()),
        (tracing::Level::DEBUG, "tungstenite::protocol")
            | (
                tracing::Level::TRACE,
                "tungstenite::handshake::client"
                    | "tungstenite::protocol"
                    | "tungstenite::protocol::frame"
            )
    )
}

#[cfg(test)]
#[path = "startup_orchestration_tests.rs"]
mod tests;

pub(super) async fn run_main_inner(
    mut cli: Cli,
    arg0_paths: Arg0DispatchPaths,
    loader_overrides: LoaderOverrides,
    motion_ready: impl std::future::Future<Output = std::io::Result<crate::motion::MotionMode>>,
) -> std::io::Result<AppExitInfo> {
    cli.cloud
        .validate(
            &cli.shared,
            &cli.config_overrides,
            cli.resume_picker
                || cli.resume_last
                || cli.resume_session_id.is_some()
                || cli.fork_picker
                || cli.fork_last
                || cli.fork_session_id.is_some(),
        )
        .map_err(std::io::Error::other)?;
    if cli.cloud.enabled
        && (cli.approval_policy.is_some()
            || cli.initial_approval_preset.is_some()
            || cli.web_search)
    {
        return Err(std::io::Error::other(
            "--cloud uses server-managed permissions and web search",
        ));
    }
    if cli.cloud.enabled && cli.resume_include_non_interactive {
        return Err(std::io::Error::other(
            "--include-non-interactive is not supported with --cloud",
        ));
    }
    let strict_config = cli.strict_config;
    if cli.shared.worktree && (cli.fork_picker || cli.fork_last) {
        return Err(std::io::Error::other(
            "`codex fork --worktree` requires an explicit session ID",
        ));
    }
    let (sandbox_mode, approval_policy) = if cli.dangerously_bypass_approvals_and_sandbox {
        (
            Some(SandboxMode::DangerFullAccess),
            Some(AskForApproval::Never.to_core()),
        )
    } else {
        (
            cli.sandbox_mode.map(Into::<SandboxMode>::into),
            cli.approval_policy.map(Into::into),
        )
    };

    let mut cli_kv_overrides = match cli.config_overrides.parse_overrides() {
        Ok(v) => v,
        #[allow(clippy::print_stderr)]
        Err(e) => {
            eprintln!("Error parsing -c overrides: {e}");
            std::process::exit(1);
        }
    };
    // we load config.toml here to determine project state.
    #[allow(clippy::print_stderr)]
    let codex_home = match find_codex_home() {
        Ok(codex_home) => codex_home.to_path_buf(),
        Err(err) => {
            eprintln!("Error finding codex home: {err}");
            std::process::exit(1);
        }
    };

    let mut launch_loader_overrides = loader_overrides.clone();
    if let Some(profile_v2) = cli.config_profile_v2.as_ref() {
        let user_config_path = resolve_profile_v2_config_path(&codex_home, profile_v2);
        launch_loader_overrides.user_config_path = Some(user_config_path);
        launch_loader_overrides.user_config_profile = Some(profile_v2.clone());
    }
    let embedded_network_policy =
        codex_app_server_client::EmbeddedNetworkPolicy::load(&launch_loader_overrides).await;
    let workload_identity_selected = is_workload_identity_selected();

    let override_usage = std::mem::take(&mut cli.shared.override_usage);
    let _ = override_usage;
    let embedded_search_preflight = cli.web_search
        && cli_kv_overrides.is_empty()
        && !workload_identity_selected
        && loader_overrides_are_default(&launch_loader_overrides)
        && !strict_config
        && !cli.bypass_hook_trust;
    // Only explicit launch overrides participate in daemon selection.
    if cli.auto_review {
        let mut config = cli.config_overrides.clone();
        cli.shared.take_auto_review_config_overrides(&mut config);
        if cli.agents_overview {
            // The overview has no initial thread. Keep its invocation defaults locally.
            cli_kv_overrides = config.parse_overrides().map_err(std::io::Error::other)?;
        } else {
            cli.initial_approval_preset = Some(InitialApprovalPreset {
                config,
                overrides_root_permissions: false,
            });
        }
    }
    // Like --model, --search applies to the thread without configuring the daemon.
    // Append it after explicit -c overrides to preserve its precedence.
    if cli.web_search {
        cli_kv_overrides.push(("web_search".into(), "live".into()));
    }

    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if let Some(hint) = override_usage.tui_migration_hint() {
        startup_recovery::remember_migration_hint(hint);
    }
    let hint_on_stderr = cli.agents_overview || !interactive;
    let finish_migration_hint = || {
        if hint_on_stderr {
            startup_recovery::print_migration_hint();
        }
    };
    if !cli.oss {
        finish_migration_hint();
    }
    if !interactive {
        let validation_target =
            app_server_target_for_launch(cli.cloud.enabled, workload_identity_selected)?;
        let validation_environment_manager =
            if should_load_configured_environments(&loader_overrides, &validation_target) {
                EnvironmentManager::prepare_from_codex_home(&codex_home).await
            } else {
                EnvironmentManager::prepare_from_env().await
            }
            .map_err(std::io::Error::other)?;
        let validation_cwd = config_cwd_for_app_server_target(
            cli.cwd.as_deref(),
            &validation_target,
            validation_environment_manager.default_environment_is_remote(),
        )?;
        let validation_loader_overrides = launch_loader_overrides.clone();
        let validation_bootstrap = load_bootstrap_config_or_exit(
            &codex_home,
            validation_cwd.as_ref(),
            cli_kv_overrides.clone(),
            validation_loader_overrides.clone(),
            strict_config,
            CloudConfigBundleLoader::default(),
        )
        .await;
        let validation_cloud_config_bundle = if workload_identity_selected {
            cloud_config_bundle_for_app_server_target(
                &validation_target,
                &validation_bootstrap,
                &codex_home,
                &embedded_network_policy,
                /*resolution*/ None,
            )
            .await?
        } else {
            CloudConfigBundleLoader::default()
        };
        load_config_or_exit(
            cli_kv_overrides.clone(),
            ConfigOverrides {
                model: cli.model.clone(),
                approval_policy,
                sandbox_mode,
                cwd: validation_cwd.map(AbsolutePathBuf::into_path_buf),
                model_provider: cli
                    .oss
                    .then(|| {
                        resolve_oss_provider(
                            cli.oss_provider.as_deref(),
                            &validation_bootstrap.config_toml,
                        )
                    })
                    .flatten(),
                bypass_hook_trust: cli.bypass_hook_trust.then_some(true),
                additional_writable_roots: cli.add_dir.clone(),
                ..Default::default()
            },
            validation_loader_overrides,
            validation_cloud_config_bundle,
            strict_config,
        )
        .await;
    }

    // Skip launch overrides that a plain resume command cannot reconstruct.
    // A provider configured with env_key still needs that variable on the next turn.
    if (cli.terminal_resume.is_some()
        && dirs::home_dir().is_none_or(|home| {
            !crate::app::terminal_resume::uses_default_home(&codex_home, &home)
        }))
        || workload_identity_selected
        || cli.oss
        || cli.config_profile_v2.is_some()
        || cli.sandbox_mode.is_some()
        || cli.approval_policy.is_some()
        || cli.initial_approval_preset.is_some()
        || cli.dangerously_bypass_approvals_and_sandbox
        || !cli.add_dir.is_empty()
        || !cli_kv_overrides.is_empty()
        || !loader_overrides_are_default(&launch_loader_overrides)
        || strict_config
        || cli.bypass_hook_trust
        || std::env::var_os(codex_exec_server::CODEX_EXEC_SERVER_URL_ENV_VAR).is_some()
    {
        cli.terminal_resume = None;
    }

    let initial_screen = if cli.resume_picker || cli.fork_picker || cli.agents_overview {
        startup_draft::StartupDraftInitialScreen::SessionPicker
    } else if !cli.cloud.enabled
        && !cli.oss
        && embedded_search_preflight
        && launch_loader_overrides.packaged_defaults_path.is_none()
        && startup_preflight::should_delay_startup_composer_for_first_login(
            &codex_home,
            codex_config::loader::system_config_toml_file(),
            || codex_config::loader::has_local_managed_configuration(&codex_home),
            |name| std::env::var_os(name),
        )
    {
        startup_draft::StartupDraftInitialScreen::Onboarding
    } else {
        startup_draft::StartupDraftInitialScreen::Composer
    };
    let session_action = if cli.fork_picker || cli.fork_last || cli.fork_session_id.is_some() {
        startup_draft::StartupDraftSessionAction::Fork
    } else if cli.resume_picker || cli.resume_last || cli.resume_session_id.is_some() {
        startup_draft::StartupDraftSessionAction::Resume
    } else {
        startup_draft::StartupDraftSessionAction::New
    };
    let presentation_target =
        app_server_target_for_launch(cli.cloud.enabled, workload_identity_selected)?;
    let prepared_environment_manager =
        if should_load_configured_environments(&launch_loader_overrides, &presentation_target) {
            EnvironmentManager::prepare_from_codex_home(&codex_home).await
        } else {
            EnvironmentManager::prepare_from_env().await
        }
        .map_err(std::io::Error::other)?;
    if cli.shared.worktree
        && (presentation_target.uses_remote_workspace()
            || prepared_environment_manager.default_environment_is_remote())
    {
        return Err(std::io::Error::other(
            "`--worktree` is only supported for local sessions",
        ));
    }
    let cwd = cli.cwd.clone();
    let config_cwd = config_cwd_for_app_server_target(
        cwd.as_deref(),
        &presentation_target,
        prepared_environment_manager.default_environment_is_remote(),
    )?;
    // Reuse the profile path resolved above; do not reconstruct profile precedence here.
    let loader_overrides = launch_loader_overrides;
    let presentation = startup_presentation::load(
        &cli,
        &codex_home,
        loader_overrides.clone(),
        cli_kv_overrides.clone(),
        config_cwd,
        motion_ready,
    )
    .await
    .map_err(|err| {
        if let Some(config_error) = err
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<ConfigLoadError>())
        {
            std::io::Error::other(format!(
                "loading config.toml:\n{}",
                format_config_error_with_source(config_error.config_error())
            ))
        } else {
            err
        }
    })?;
    // Without a chat panel we must print before the terminal redirects stderr.
    // Only recommend a restart if we already know the OSS provider supports a daemon.
    if cli.oss && hint_on_stderr {
        finish_migration_hint();
    }
    let bootstrap_auth = bootstrap_auth_config(&codex_home, &presentation.bootstrap_config)?;
    let resolution = if interactive {
        codex_cloud_config::ensure_config_server_login(
            embedded_network_policy.bind_bootstrap_auth(bootstrap_auth.clone()),
            presentation
                .bootstrap_config
                .config_layer_stack
                .requirements_toml(),
            device_login::config_server_login_method,
        )
        .await?
    } else {
        None
    };
    // Keep normal terminal signals available until local configuration is ready. Once raw
    // mode begins, StartupDraft immediately takes ownership of input.
    let (initialized_terminal, terminal_restore_guard) = tokio::task::spawn_blocking(|| {
        tui::init().map(|terminal| (terminal, TerminalRestoreGuard::new()))
    })
    .await
    .map_err(std::io::Error::other)??;
    // Snapshot the backend size sampled during init, before any viewport changes or resizes.
    let initial_terminal_size = initialized_terminal.terminal.last_known_screen_size;
    let terminal_size_tags = crate::terminal_size_telemetry::tags(initial_terminal_size);
    let startup_presentation::StartupPresentation {
        bootstrap_config,
        config_cwd,
        mut screen,
        local_settings,
    } = presentation;
    screen.use_alt_screen = determine_alt_screen_mode(
        cli.no_alt_screen,
        local_settings.tui.alternate_screen,
        initialized_terminal.prefer_inline_screen,
    );
    screen.transcript_mode = crate::transcript_mode::TranscriptMode::resolve(
        screen.transcript_mode.is_owned(),
        screen.use_alt_screen,
    );
    let mut startup_draft = startup_draft::StartupDraft::new(
        initialized_terminal,
        terminal_restore_guard,
        initial_screen,
        session_action,
        screen,
    )?;

    let app_server_target =
        app_server_target_for_launch(cli.cloud.enabled, workload_identity_selected)?;
    let cloud_preview_available = app_server_target.uses_embedded_network_policy();
    let remote_cwd_override: Option<PathBuf> = None;

    let local_runtime_paths = ExecServerRuntimeOptions::from_optional_paths(
        arg0_paths.codex_self_exe.clone(),
        arg0_paths.codex_linux_sandbox_exe.clone(),
    )?;
    // The pre-paint bootstrap used these same local/remote config inputs. Reuse it here;
    // implicit daemon discovery above changes transport, not the client configuration cwd.
    let screen_reader_result = if !loader_overrides.ignore_user_config {
        startup_draft
            .run_until(screen_reader::initialize(
                &bootstrap_config.config_layer_stack,
            ))
            .await?
    } else {
        Ok(())
    };
    let cloud_config_bundle = startup_draft
        .run_until(cloud_config_bundle_for_app_server_target(
            &app_server_target,
            &bootstrap_config,
            &codex_home,
            &embedded_network_policy,
            resolution.as_ref(),
        ))
        .await??;
    let bootstrap_config_toml = &bootstrap_config.config_toml;

    let cwd_override = cwd.clone();

    let mut manually_selected_oss_provider = None;
    let model_provider_override = if cli.oss {
        let bootstrap_config_with_cloud_config;
        let config_toml_for_oss = if cli.oss_provider.is_none() {
            // The first load intentionally skips cloud config so we can read
            // auth/base-url settings needed to fetch the bundle. If OSS mode
            // needs a default provider from config, reload with the bundle.
            bootstrap_config_with_cloud_config = startup_draft
                .run_until(load_bootstrap_config_or_exit(
                    &codex_home,
                    config_cwd.as_ref(),
                    cli_kv_overrides.clone(),
                    loader_overrides.clone(),
                    strict_config,
                    cloud_config_bundle.clone(),
                ))
                .await?;
            &bootstrap_config_with_cloud_config.config_toml
        } else {
            bootstrap_config_toml
        };

        let resolved = resolve_oss_provider(cli.oss_provider.as_deref(), config_toml_for_oss);

        if let Some(provider) = resolved {
            Some(provider)
        } else {
            let selection = match startup_draft
                .run_until(oss_selection::detect_oss_provider())
                .await?
            {
                oss_selection::OssProviderDetection::AutoSelected(selection) => selection,
                oss_selection::OssProviderDetection::NeedsSelection {
                    lmstudio_status,
                    ollama_status,
                } => {
                    startup_draft
                        .with_picker(|| {
                            oss_selection::select_oss_provider(lmstudio_status, ollama_status)
                        })
                        .await?
                }
            };
            let provider = selection.provider;
            if provider == "__CANCELLED__" {
                return Err(std::io::Error::other(
                    "OSS provider selection was cancelled by user",
                ));
            }
            if selection.manually_selected {
                manually_selected_oss_provider = Some(provider.clone());
            }
            Some(provider)
        }
    } else {
        None
    };

    if cli.oss && !hint_on_stderr {
        finish_migration_hint();
    }

    // Pass the --oss provider to the embedded app-server so catalog reloads keep
    // the launch choice after workspace requirements are removed.
    if let Some(provider) = &model_provider_override {
        cli_kv_overrides.push((
            "model_provider".to_string(),
            toml::Value::String(provider.clone()),
        ));
    }

    // When using `--oss`, let the bootstrapper pick the model based on selected provider
    let model = if let Some(model) = &cli.model {
        Some(model.clone())
    } else if cli.oss {
        // Use the provider from model_provider_override
        model_provider_override
            .as_ref()
            .and_then(|provider_id| get_default_model_for_oss_provider(provider_id))
            .map(std::borrow::ToOwned::to_owned)
    } else {
        None // No model specified, will use the default.
    };

    let additional_dirs = cli.add_dir.clone();

    let mut overrides = ConfigOverrides {
        model,
        approval_policy,
        sandbox_mode,
        cwd: cwd_override,
        model_provider: model_provider_override.clone(),
        codex_self_exe: arg0_paths.codex_self_exe.clone(),
        codex_linux_sandbox_exe: arg0_paths.codex_linux_sandbox_exe.clone(),
        show_raw_agent_reasoning: cli.oss.then_some(true),
        bypass_hook_trust: cli.bypass_hook_trust.then_some(true),
        additional_writable_roots: additional_dirs,
        ..Default::default()
    };

    let mut config = startup_draft
        .run_until(load_config_or_exit(
            cli_kv_overrides.clone(),
            overrides.clone(),
            loader_overrides.clone(),
            cloud_config_bundle.clone(),
            strict_config,
        ))
        .await?;
    if app_server_target == AppServerTarget::Cloud {
        cloud_backend::validate_cli_config(&config).map_err(std::io::Error::other)?;
    }
    if app_server_target == AppServerTarget::Cloud
        || app_server_target.uses_embedded_network_policy()
    {
        embedded_network_policy.activate(&mut config);
    }
    let mut local_settings =
        LocalSettings::from_layers(&config.codex_home, &config.config_layer_stack)?;
    startup_draft.apply_settings(&local_settings, config.cwd.as_path());

    // Workspace policy can change the backend for requests, but not its own discovery URL.
    let policy_auth = app_server_target.auth_config_for_cloud_loader(AuthConfig {
        chatgpt_base_url: bootstrap_auth.chatgpt_base_url,
        ..config.auth_config()
    });
    let mut cloud_config_bundle = if workload_identity_selected {
        cloud_config_bundle
    } else {
        startup_draft
            .run_until(managed_config_bundle_loader_for_storage(
                embedded_network_policy.bind_bootstrap_auth(policy_auth.clone()),
                config.config_layer_stack.requirements_toml(),
                /*enable_codex_api_key_env*/ false,
                cloud_config_bundle.config_server_resolution(),
            ))
            .await??
    };
    let managed_worktree = if cli.shared.worktree {
        let (destination, bundle, worktree) = startup_draft
            .run_until(worktree_startup::prepare(
                &mut cli,
                config.clone(),
                &local_settings,
                &mut overrides,
                cli_kv_overrides.clone(),
                loader_overrides.clone(),
                strict_config,
                &app_server_target,
                &arg0_paths,
                cloud_config_bundle.clone(),
                &embedded_network_policy,
            ))
            .await?
            .map_err(startup_io_error)?;
        config = destination;
        cloud_config_bundle = bundle;
        if app_server_target.uses_embedded_network_policy() {
            embedded_network_policy.activate(&mut config);
        }
        local_settings =
            LocalSettings::from_layers(&config.codex_home, &config.config_layer_stack)?;
        startup_draft.apply_settings(&local_settings, config.cwd.as_path());
        Some(worktree)
    } else {
        None
    };
    let managed_daemon = false;
    let analytics_enabled =
        crate::local_settings::launch_analytics_enabled(&config.config_layer_stack)?;
    let connection: Option<(AppServerClient, app_server_session::NetworkPolicy)> = None;
    if app_server_target == AppServerTarget::Embedded {
        embedded_network_policy.activate(&mut config);
    }
    let daemon_startup_warning: Option<String> = None;
    #[cfg(target_os = "macos")]
    let local_runtime_paths = local_runtime_paths.with_allowed_symlinked_codex_home(
        codex_config::allowed_symlinked_codex_home(&config.config_layer_stack, &config.codex_home),
    );
    let environment_manager = Arc::new(
        prepared_environment_manager
            .build(
                Some(local_runtime_paths),
                // MCP can send sensitive headers independently of the server's model provider.
                local_settings
                    .http_client_factory(&config.application_network_policy)
                    .with_sensitive_header_protection(),
            )
            .map_err(std::io::Error::other)?,
    );

    let otel_originator = originator().value;
    let otel = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        build_tui_otel_provider(&config, analytics_enabled)
    })) {
        Ok(Ok(otel)) => otel,
        Ok(Err(e)) => {
            startup_draft.flush_pending_events().await?;
            startup_draft
                .tui_mut()
                .with_restored(crate::tui::TerminalHandoff::Restore, || async {
                    #[allow(clippy::print_stderr)]
                    {
                        eprintln!("Could not create otel exporter: {e}");
                    }
                    Ok::<(), std::io::Error>(())
                })
                .await?;
            None
        }
        Err(_) => {
            #[allow(clippy::print_stderr)]
            {
                eprintln!("Could not create otel exporter: panicked during initialization");
            }
            startup_draft.tui_mut().recover_after_caught_panic()?;
            None
        }
    };
    let metrics = otel
        .as_ref()
        .and_then(codex_otel::OtelProvider::metrics)
        .cloned();
    let statusline_metrics = crate::statusline_metrics::StatuslineMetrics::new(
        &config.otel,
        analytics_enabled,
        metrics.clone(),
        &otel_originator,
    );
    if let Some(metrics) = &metrics {
        let _ = codex_otel::record_process_start_once(metrics, otel_originator.as_str());
        let telemetry =
            codex_rollout::sqlite_telemetry_recorder(metrics.clone(), otel_originator.as_str());
        let _ = codex_state::install_process_db_telemetry(telemetry);
    }
    let _ = terminal_size_tags;
    let _ = session_action;

    set_default_client_residency_requirement(config.enforce_residency.value());

    // Resume verifies the actual roots returned by the server, including read-only ones.
    if !(cli.resume_picker || cli.resume_last || cli.resume_session_id.is_some())
        && cli.initial_approval_preset.is_none()
        && let Some(warning) = add_dir_warning_message(
            &cli.add_dir,
            &config.permissions.effective_permission_profile(),
            config.cwd.as_path(),
        )
    {
        #[allow(clippy::print_stderr)]
        {
            restore_terminal_before_fatal_exit();
            eprintln!("Error adding directories: {warning}");
            if let Some(worktree) = managed_worktree.as_ref() {
                worktree.report_startup_failure();
            }
            if let Some(otel) = otel {
                let _ = otel
                    .shutdown_with_timeout(INTERACTIVE_OTEL_SHUTDOWN_TIMEOUT)
                    .await;
            }
            std::process::exit(1);
        }
    }

    if !app_server_target.uses_remote_workspace() && !workload_identity_selected {
        #[allow(clippy::print_stderr)]
        if let Err(err) = startup_draft
            .run_until(enforce_login_restrictions(&config.auth_config()))
            .await?
        {
            restore_terminal_before_fatal_exit();
            eprintln!("{err}");
            if let Some(worktree) = managed_worktree.as_ref() {
                worktree.report_startup_failure();
            }
            if let Some(otel) = otel {
                let _ = otel
                    .shutdown_with_timeout(INTERACTIVE_OTEL_SHUTDOWN_TIMEOUT)
                    .await;
            }
            std::process::exit(1);
        }
    }

    // An unavailable optional text log must not prevent the server from
    // recovering storage when the configured directories overlap.
    let text_log = local_settings.log_dir.as_deref().map(|log_dir| {
        crate::session_logs::create_log_root(log_dir)?;
        let mut log_file_opts = OpenOptions::new();
        log_file_opts.create(true).append(true);

        // Ensure the file is only readable and writable by the current user.
        // Doing the equivalent to `chmod 600` on Windows is quite a bit more
        // code and requires the Windows API crates.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            log_file_opts.mode(0o600);
        }

        log_file_opts.open(log_dir.join(TUI_LOG_FILE_NAME))
    });
    let (text_log, text_log_error) = match text_log.transpose() {
        Ok(file) => (file, None),
        Err(err) => (None, Some(err)),
    };
    let (tui_file_layer, _tui_file_log_guard) = if let Some(log_file) = text_log {
        let (non_blocking, guard) = non_blocking(log_file);
        let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            EnvFilter::new(
                "codex_core=info,codex_plugin_materialization=info,codex_tui=info,codex_rmcp_client=info,codex_realtime_webrtc=warn",
            )
        });
        let file_layer = tracing_subscriber::fmt::layer()
            .with_writer(non_blocking)
            .with_target(true)
            .with_ansi(false)
            .with_span_events(
                tracing_subscriber::fmt::format::FmtSpan::NEW
                    | tracing_subscriber::fmt::format::FmtSpan::CLOSE,
            )
            .with_filter(env_filter);
        (Some(file_layer), Some(guard))
    } else {
        (None, None)
    };

    let feedback = codex_feedback::CodexFeedback::new();
    let feedback_layer = feedback.logger_layer();
    let (session_logs, _log_guard) = crate::session_logs::start(local_settings.log_root());
    let feedback_metadata_layer = feedback.metadata_layer();

    // Local launches that can fall back to embedded must wait for storage.
    if !app_server_target.uses_embedded_network_policy()
        && let Some(provider_id) = model_provider_override.as_deref()
    {
        startup_draft.flush_pending_events().await?;
        prepare_oss_provider(startup_draft.tui_mut(), &config, provider_id).await?;
    }

    let otel_logger_layer = otel.as_ref().and_then(|o| o.logger_layer());

    let otel_tracing_layer = otel.as_ref().and_then(|o| o.tracing_layer());

    let (embedded_storage, embedded_layer) = EmbeddedStorage::with_log_layer();
    let _ = tracing_subscriber::registry()
        .with(tui_file_layer)
        .with(feedback_layer)
        .with(session_logs)
        .with(feedback_metadata_layer)
        .with(embedded_layer)
        .with(otel_logger_layer)
        .with(otel_tracing_layer)
        .with(tracing_subscriber::filter::filter_fn(safe_to_log))
        .try_init();
    if let Some(err) = text_log_error {
        tracing::warn!("Could not open the configured TUI text log: {err}");
    }
    if let Err(err) = screen_reader_result {
        tracing::warn!("Could not save screen-reader detection: {err}");
    }

    // Keep the large app future off the enclosing CLI startup stack during transitions.
    let app_result = crate::boxed_future!(run_ratatui_app(
        cli,
        arg0_paths,
        loader_overrides,
        strict_config,
        app_server_target,
        connection,
        remote_cwd_override,
        config,
        local_settings,
        statusline_metrics,
        analytics_enabled,
        manually_selected_oss_provider,
        overrides,
        cli_kv_overrides,
        cloud_config_bundle,
        policy_auth.chatgpt_base_url,
        feedback,
        environment_manager,
        embedded_network_policy,
        embedded_storage,
        cloud_preview_available,
        managed_worktree.clone(),
        daemon_startup_warning,
        managed_daemon,
        startup_draft,
    ))
    .await
    .map_err(startup_io_error);

    if let Some(worktree) = managed_worktree.as_ref() {
        worktree.report_startup_failure();
    }

    if let Some(otel) = otel
        && let Err(err) = otel
            .shutdown_with_timeout(INTERACTIVE_OTEL_SHUTDOWN_TIMEOUT)
            .await
    {
        warn!(error = %err, "failed to finish interactive telemetry shutdown");
    }

    app_result
}
