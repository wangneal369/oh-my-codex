use super::*;

pub(in crate::request_processors) const APP_READ_MAX_IDS: usize = 100;

impl AppsRequestProcessor {
    pub(crate) async fn apps_read(
        &self,
        params: AppsReadParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let AppsReadParams { app_ids, .. } = params;
        if app_ids.len() > APP_READ_MAX_IDS {
            return Err(invalid_params(format!(
                "app/read accepts at most {APP_READ_MAX_IDS} appIds"
            )));
        }

        let mut seen_app_ids = HashSet::new();
        let missing_app_ids = app_ids
            .into_iter()
            .filter(|app_id| seen_app_ids.insert(app_id.clone()))
            .collect::<Vec<_>>();
        Ok(Some(
            AppsReadResponse {
                apps: Vec::new(),
                missing_app_ids,
            }
            .into(),
        ))
    }
}
