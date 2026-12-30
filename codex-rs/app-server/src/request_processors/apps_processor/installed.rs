use super::*;

impl AppsRequestProcessor {
    pub(crate) async fn apps_installed(
        &self,
        _params: AppsInstalledParams,
    ) -> Result<AppsInstalledResponse, JSONRPCErrorError> {
        Ok(AppsInstalledResponse { apps: Vec::new() })
    }
}
