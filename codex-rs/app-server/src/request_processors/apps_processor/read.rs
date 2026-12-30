use super::*;

pub(in crate::request_processors) const APP_READ_MAX_IDS: usize = 100;
const APPS_READ_DURATION_METRIC: &str = "codex.apps.read.duration_ms";

impl AppsRequestProcessor {
    pub(crate) async fn apps_read(
        &self,
        params: AppsReadParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let started_at = Instant::now();
        let AppsReadParams {
            app_ids,
            thread_id,
            include_tools,
        } = params;
        if app_ids.len() > APP_READ_MAX_IDS {
            return Err(invalid_params(format!(
                "app/read accepts at most {APP_READ_MAX_IDS} appIds"
            )));
        }

        let mut seen_app_ids = HashSet::new();
        let app_ids = app_ids
            .into_iter()
            .filter(|app_id| seen_app_ids.insert(app_id.clone()))
            .collect::<Vec<_>>();
        let (mut config, mcp_manager) = self.load_apps_config(thread_id.as_deref()).await?;
        let auth = match mcp_manager
            .auth_manager()
            .auth_with_http_client_factory()
            .await
        {
            Some((auth, factory)) => {
                config.application_network_policy = factory.network_policy().clone();
                Some(auth)
            }
            None => None,
        };
        let _runtime = self
            .thread_manager
            .runtime_auth_for_mcp_manager(&config, &mcp_manager)
            .map_err(|error| internal_error(error.to_string()))?;
        if !config
            .features
            .apps_enabled_for_auth(auth.as_ref().is_some_and(CodexAuth::uses_codex_backend))
        {
            let response = AppsReadResponse {
                apps: Vec::new(),
                missing_app_ids: app_ids,
            };
            record_apps_read_duration(started_at, include_tools);
            return Ok(Some(response.into()));
        }
        let response = AppsReadResponse {
            apps: Vec::new(),
            missing_app_ids: app_ids,
        };
        record_apps_read_duration(started_at, include_tools);
        Ok(Some(response.into()))
    }
}

fn record_apps_read_duration(started_at: Instant, include_tools: bool) {
    let include_tools = if include_tools { "true" } else { "false" };
    if let Some(metrics) = codex_otel::global() {
        let _ = metrics.record_duration(
            APPS_READ_DURATION_METRIC,
            started_at.elapsed(),
            &[("include_tools", include_tools)],
        );
    }
}
