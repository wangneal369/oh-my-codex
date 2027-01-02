// Release builds exceed rustc's default query depth when laying out the async
// MessageProcessor::handle_initialized_client_request future.
#![recursion_limit = "256"]

//! Shared in-process app-server client facade for CLI surfaces.
//!
//! This crate wraps [`omc_app_server::in_process`] directly behind a zero-task
//! async facade used by TUI and `exec`. It centralizes:
//!
//! - Runtime startup and initialize-capabilities handshake.
//! - Typed caller-provided startup identity (`SessionSource` + client name).
//! - Typed and raw request/notification dispatch (with CLI Search MCP preference).
//! - Server request resolution and rejection.
//! - Ordered transcript delivery backed by `omc_app_server::in_process`'s
//!   unbounded MCP-progress-coalescing event queue.
//! - Bounded graceful shutdown with abort fallback.

#[cfg(any(test, feature = "test-support"))]
mod event_queue;
mod events;
mod path;
pub use events::AppServerEvent;
pub use events::RequestResult;
pub use events::TypedRequestError;
use events::decode_typed_response;
mod server_request;
pub use server_request::AppServerReplyHandle;

#[cfg(any(test, feature = "test-support"))]
use std::io::Error as IoError;
#[cfg(any(test, feature = "test-support"))]
use std::io::ErrorKind;
use std::io::Result as IoResult;
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::time::Duration;

pub use omc_app_server::app_server_control_socket_path;
pub use omc_app_server::cli_voice_gateway;
pub use omc_app_server::in_process::DEFAULT_IN_PROCESS_CHANNEL_CAPACITY;
pub use omc_app_server::in_process::EmbeddedNetworkPolicy;
pub use omc_app_server::in_process::EmbeddedStorage;
use omc_app_server::in_process::InProcessClientHandle;
use omc_app_server::in_process::InProcessClientSender;
pub use omc_app_server::in_process::InProcessServerEvent;
use omc_app_server::in_process::InProcessStartArgs;
pub use omc_app_server::in_process::LocalStateDbStartupError;
use omc_app_server::in_process::LogDbLayer;
pub use omc_app_server::in_process::StateDbHandle;
pub use omc_app_server::in_process::ThreadPermissions;
#[cfg(any(test, feature = "test-support"))]
use omc_app_server::in_process::ThreadPermissionsReader;
pub use omc_app_server::verified_local_daemon_socket;
use omc_app_server_protocol::ClientInfo;
use omc_app_server_protocol::ClientNotification;
use omc_app_server_protocol::ClientRequest;
use omc_app_server_protocol::ConfigWarningNotification;
use omc_app_server_protocol::InitializeCapabilities;
use omc_app_server_protocol::InitializeParams;
use omc_app_server_protocol::JSONRPCErrorError;
use omc_app_server_protocol::RequestId;
use omc_app_server_protocol::Result as JsonRpcResult;
use omc_app_server_protocol::ThreadSource;
use omc_arg0::Arg0DispatchPaths;
use omc_config::CloudConfigBundleLoader;
use omc_config::LoaderOverrides;
use omc_config::NoopThreadConfigLoader;
use omc_core::config::Config;
pub use omc_exec_server::EnvironmentManager;
pub use omc_exec_server::ExecServerRuntimeOptions;
use omc_features::Feature;
use omc_protocol::ThreadId;
use omc_protocol::protocol::SessionSource;
use omc_utils_absolute_path::AbsolutePathBuf;
use serde::de::DeserializeOwned;
#[cfg(any(test, feature = "test-support"))]
use tokio::sync::mpsc;
#[cfg(any(test, feature = "test-support"))]
use tokio::sync::oneshot;
#[cfg(any(test, feature = "test-support"))]
use tokio::time::timeout;
use toml::Value as TomlValue;

pub use crate::path::AppServerPath;

/// Transitional access to core-only embedded app-server types.
pub mod legacy_core {
    pub mod config {
        pub use omc_core::config::*;

        pub mod edit {
            pub use omc_core::config::edit::*;
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
const CHANNEL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Clone)]
pub struct InProcessClientStartArgs {
    /// This client collects fresh human decisions for managed command checkpoints.
    pub required_human_approval: bool,
    /// Resolved argv0 dispatch paths used by command execution internals.
    pub arg0_paths: Arg0DispatchPaths,
    /// Shared config used to initialize app-server runtime.
    pub config: Arc<Config>,
    /// CLI config overrides that are already parsed into TOML values.
    pub cli_overrides: Vec<(String, TomlValue)>,
    /// Loader override knobs used by config API paths.
    pub loader_overrides: LoaderOverrides,
    /// Whether config API paths should reject unknown config fields.
    pub strict_config: bool,
    /// Preloaded cloud config bundle provider.
    pub cloud_config_bundle: CloudConfigBundleLoader,
    /// Policy shared with transports created by the embedder before startup.
    pub embedded_network_policy: EmbeddedNetworkPolicy,
    /// SQLite tracing layer used to flush recently emitted logs.
    pub log_db: Option<LogDbLayer>,
    /// Process-wide SQLite state handle shared with the embedded app-server.
    pub state_db: Option<StateDbHandle>,
    /// Environment manager used by core execution and filesystem operations.
    pub environment_manager: Arc<EnvironmentManager>,
    /// Startup warnings emitted after initialize succeeds.
    pub config_warnings: Vec<ConfigWarningNotification>,
    /// Session source recorded in app-server thread metadata.
    pub session_source: SessionSource,
    /// Whether auth loading should honor the `CODEX_API_KEY` environment variable.
    pub enable_codex_api_key_env: bool,
    /// Client name reported during initialize.
    pub client_name: String,
    /// Client version reported during initialize.
    pub client_version: String,
    /// Whether experimental APIs are requested at initialize time.
    pub experimental_api: bool,
    /// Whether MCP servers may send `openai/form` elicitation requests.
    pub mcp_server_openai_form_elicitation: bool,
    /// Notification methods this client opts out of receiving.
    pub opt_out_notification_methods: Vec<String>,
    /// Queue capacity for command and embedded-runtime channels (clamped to at least 1).
    pub channel_capacity: usize,
}

impl InProcessClientStartArgs {
    /// Builds initialize params from caller-provided metadata.
    pub fn initialize_params(&self) -> InitializeParams {
        let capabilities = InitializeCapabilities {
            required_human_approval: self.required_human_approval,
            explicit_gateway_oauth: false,
            experimental_api: self.experimental_api,
            request_attestation: false,
            extensions: None,
            opt_out_notification_methods: if self.opt_out_notification_methods.is_empty() {
                None
            } else {
                Some(self.opt_out_notification_methods.clone())
            },
            mcp_server_openai_form_elicitation: self.mcp_server_openai_form_elicitation,
        };

        InitializeParams {
            client_info: ClientInfo {
                name: self.client_name.clone(),
                title: None,
                version: self.client_version.clone(),
            },
            capabilities: Some(capabilities),
        }
    }

    fn into_runtime_start_args(self) -> InProcessStartArgs {
        let initialize = self.initialize_params();
        InProcessStartArgs {
            arg0_paths: self.arg0_paths,
            config: self.config,
            cli_overrides: self.cli_overrides,
            loader_overrides: self.loader_overrides,
            strict_config: self.strict_config,
            cloud_config_bundle: self.cloud_config_bundle,
            embedded_network_policy: self.embedded_network_policy,
            thread_config_loader: Arc::new(NoopThreadConfigLoader),
            log_db: self.log_db,
            state_db: self.state_db,
            environment_manager: self.environment_manager,
            config_warnings: self.config_warnings,
            session_source: self.session_source,
            enable_codex_api_key_env: self.enable_codex_api_key_env,
            initialize,
            channel_capacity: self.channel_capacity,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub enum InProcessCommand {
    Request {
        request: Box<ClientRequest>,
        response_tx: oneshot::Sender<IoResult<RequestResult>>,
    },
    Notify {
        notification: ClientNotification,
        response_tx: oneshot::Sender<IoResult<()>>,
    },
    ResolveServerRequest {
        request_id: RequestId,
        result: JsonRpcResult,
        response_tx: oneshot::Sender<IoResult<()>>,
    },
    RejectServerRequest {
        request_id: RequestId,
        error: JSONRPCErrorError,
        response_tx: oneshot::Sender<IoResult<()>>,
    },
    Shutdown {
        response_tx: oneshot::Sender<IoResult<()>>,
    },
}

enum ClientInner {
    Direct {
        handle: InProcessClientHandle,
        prefer_search_mcp: bool,
    },
    #[cfg(any(test, feature = "test-support"))]
    Channel {
        command_tx: mpsc::Sender<InProcessCommand>,
        thread_permissions_reader: ThreadPermissionsReader,
        event_rx: event_queue::Receiver<InProcessServerEvent>,
        worker_handle: Option<tokio::task::JoinHandle<()>>,
    },
}

#[derive(Clone)]
enum RequestHandleInner {
    Direct {
        sender: InProcessClientSender,
        prefer_search_mcp: bool,
    },
    #[cfg(any(test, feature = "test-support"))]
    Channel(mpsc::Sender<InProcessCommand>),
}

/// Zero-task in-process app-server client facade for local CLI surfaces.
pub struct AppServerClient {
    inner: ClientInner,
}

/// Cloneable request/reply handle targeting an in-process app-server runtime.
#[derive(Clone)]
pub struct AppServerRequestHandle {
    inner: RequestHandleInner,
}

impl AppServerClient {
    /// Starts the in-process runtime directly with coalesced event delivery.
    pub async fn start(args: InProcessClientStartArgs) -> IoResult<Self> {
        Self::start_inner(args, /*storage*/ None).await
    }

    /// Start an embedded connection with storage managed by app-server.
    pub async fn start_with_local_storage(
        args: InProcessClientStartArgs,
        storage: &mut EmbeddedStorage,
    ) -> IoResult<Self> {
        Self::start_inner(args, Some(storage)).await
    }

    async fn start_inner(
        args: InProcessClientStartArgs,
        storage: Option<&mut EmbeddedStorage>,
    ) -> IoResult<Self> {
        let prefer_search_mcp = args.experimental_api
            && matches!(
                args.session_source,
                SessionSource::Cli | SessionSource::Exec
            )
            && args.config.features.enabled(Feature::PreferSearchMcp);
        let args = args.into_runtime_start_args();
        let handle = match storage {
            Some(storage) => Box::pin(storage.start_coalesced(args)).await?,
            None => omc_app_server::in_process::start_coalesced(args).await?,
        };
        Ok(Self {
            inner: ClientInner::Direct {
                handle,
                prefer_search_mcp,
            },
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn thread_permissions_reader(&self) -> ThreadPermissionsReader {
        match &self.inner {
            ClientInner::Direct { handle, .. } => handle.thread_permissions_reader(),
            ClientInner::Channel {
                thread_permissions_reader,
                ..
            } => thread_permissions_reader.clone(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn channel(
        capacity: usize,
    ) -> (
        Self,
        mpsc::Receiver<InProcessCommand>,
        mpsc::UnboundedSender<InProcessServerEvent>,
    ) {
        Self::channel_with_permissions(capacity, ThreadPermissionsReader::default())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn channel_with_permissions(
        capacity: usize,
        thread_permissions_reader: ThreadPermissionsReader,
    ) -> (
        Self,
        mpsc::Receiver<InProcessCommand>,
        mpsc::UnboundedSender<InProcessServerEvent>,
    ) {
        let (command_tx, command_rx) = mpsc::channel::<InProcessCommand>(capacity);
        let (in_event_tx, mut in_event_rx) = mpsc::unbounded_channel::<InProcessServerEvent>();
        let (event_tx, event_rx) = event_queue::channel(capacity);
        let worker_handle = tokio::spawn(async move {
            while let Some(event) = in_event_rx.recv().await {
                if event_tx.send(event).is_err() {
                    break;
                }
            }
        });
        (
            Self {
                inner: ClientInner::Channel {
                    command_tx,
                    thread_permissions_reader,
                    event_rx,
                    worker_handle: Some(worker_handle),
                },
            },
            command_rx,
            in_event_tx,
        )
    }

    /// App-server platform family.
    pub fn platform_family(&self) -> Option<&str> {
        Some(std::env::consts::FAMILY)
    }

    /// App-server operating system.
    pub fn platform_os(&self) -> Option<&str> {
        Some(std::env::consts::OS)
    }

    pub fn codex_home(&self, local_codex_home: &AbsolutePathBuf) -> Option<AppServerPath> {
        Some(AppServerPath::from_app_server(
            local_codex_home.display().to_string(),
        ))
    }

    /// Reads effective permissions for a thread loaded in this embedded server.
    pub async fn thread_permissions(&self, thread_id: ThreadId) -> IoResult<ThreadPermissions> {
        match &self.inner {
            ClientInner::Direct { handle, .. } => {
                handle.thread_permissions_reader().read(thread_id).await
            }
            #[cfg(any(test, feature = "test-support"))]
            ClientInner::Channel {
                thread_permissions_reader,
                ..
            } => thread_permissions_reader.read(thread_id).await,
        }
    }

    pub fn request_handle(&self) -> AppServerRequestHandle {
        match &self.inner {
            ClientInner::Direct {
                handle,
                prefer_search_mcp,
            } => AppServerRequestHandle {
                inner: RequestHandleInner::Direct {
                    sender: handle.sender(),
                    prefer_search_mcp: *prefer_search_mcp,
                },
            },
            #[cfg(any(test, feature = "test-support"))]
            ClientInner::Channel { command_tx, .. } => AppServerRequestHandle {
                inner: RequestHandleInner::Channel(command_tx.clone()),
            },
        }
    }

    /// Sends a typed client request and returns raw JSON-RPC result.
    pub async fn request(&self, request: ClientRequest) -> IoResult<RequestResult> {
        self.request_handle().request(request).await
    }

    /// Sends a typed client request and decodes the successful response body.
    pub async fn request_typed<T>(&self, request: ClientRequest) -> Result<T, TypedRequestError>
    where
        T: DeserializeOwned,
    {
        let method = request.method_name();
        let response = self.request(request).await;
        decode_typed_response(method, response)
    }

    /// Sends a typed client notification.
    pub async fn notify(&self, notification: ClientNotification) -> IoResult<()> {
        match &self.inner {
            ClientInner::Direct { handle, .. } => handle.notify_async(notification).await,
            #[cfg(any(test, feature = "test-support"))]
            ClientInner::Channel { command_tx, .. } => {
                let (response_tx, response_rx) = oneshot::channel();
                command_tx
                    .send(InProcessCommand::Notify {
                        notification,
                        response_tx,
                    })
                    .await
                    .map_err(|_| {
                        IoError::new(
                            ErrorKind::BrokenPipe,
                            "in-process app-server worker channel is closed",
                        )
                    })?;
                response_rx.await.map_err(|_| {
                    IoError::new(
                        ErrorKind::BrokenPipe,
                        "in-process app-server notify channel is closed",
                    )
                })?
            }
        }
    }

    /// Resolves a pending server request.
    pub async fn resolve_server_request(
        &self,
        request_id: RequestId,
        result: JsonRpcResult,
    ) -> IoResult<()> {
        self.request_handle()
            .resolve_server_request(request_id, result)
            .await
    }

    /// Rejects a pending server request with JSON-RPC error payload.
    pub async fn reject_server_request(
        &self,
        request_id: RequestId,
        error: JSONRPCErrorError,
    ) -> IoResult<()> {
        self.request_handle()
            .reject_server_request(request_id, error)
            .await
    }

    /// Returns the next in-process event, or `None` when the runtime exits.
    pub async fn next_event(&mut self) -> Option<AppServerEvent> {
        match &mut self.inner {
            ClientInner::Direct { handle, .. } => handle.next_event().await.map(Into::into),
            #[cfg(any(test, feature = "test-support"))]
            ClientInner::Channel { event_rx, .. } => event_rx.recv().await.map(Into::into),
        }
    }

    /// Shuts down the in-process runtime with bounded wait.
    pub async fn shutdown(self) -> IoResult<()> {
        match self.inner {
            ClientInner::Direct { handle, .. } => handle.shutdown().await,
            #[cfg(any(test, feature = "test-support"))]
            ClientInner::Channel {
                command_tx,
                thread_permissions_reader: _,
                event_rx,
                worker_handle,
            } => {
                drop(event_rx);
                let (response_tx, response_rx) = oneshot::channel();
                if command_tx
                    .send(InProcessCommand::Shutdown { response_tx })
                    .await
                    .is_ok()
                    && let Ok(command_result) = timeout(CHANNEL_SHUTDOWN_TIMEOUT, response_rx).await
                {
                    command_result.map_err(|_| {
                        IoError::new(
                            ErrorKind::BrokenPipe,
                            "in-process app-server shutdown channel is closed",
                        )
                    })??;
                }
                if let Some(mut worker_handle) = worker_handle
                    && timeout(CHANNEL_SHUTDOWN_TIMEOUT, &mut worker_handle)
                        .await
                        .is_err()
                {
                    worker_handle.abort();
                    let _ = worker_handle.await;
                }
                Ok(())
            }
        }
    }
}

impl AppServerRequestHandle {
    /// Operating system reported by the app-server that serves these requests.
    pub fn platform_os(&self) -> Option<&str> {
        Some(std::env::consts::OS)
    }

    pub(crate) async fn resolve_server_request(
        &self,
        request_id: RequestId,
        result: JsonRpcResult,
    ) -> IoResult<()> {
        match &self.inner {
            RequestHandleInner::Direct { sender, .. } => {
                sender.respond_to_server_request(request_id, result).await
            }
            #[cfg(any(test, feature = "test-support"))]
            RequestHandleInner::Channel(command_tx) => {
                let (response_tx, response_rx) = oneshot::channel();
                command_tx
                    .send(InProcessCommand::ResolveServerRequest {
                        request_id,
                        result,
                        response_tx,
                    })
                    .await
                    .map_err(|_| {
                        IoError::new(
                            ErrorKind::BrokenPipe,
                            "in-process app-server worker channel is closed",
                        )
                    })?;
                response_rx.await.map_err(|_| {
                    IoError::new(
                        ErrorKind::BrokenPipe,
                        "in-process app-server resolve channel is closed",
                    )
                })?
            }
        }
    }

    pub(crate) async fn reject_server_request(
        &self,
        request_id: RequestId,
        error: JSONRPCErrorError,
    ) -> IoResult<()> {
        match &self.inner {
            RequestHandleInner::Direct { sender, .. } => {
                sender.fail_server_request(request_id, error).await
            }
            #[cfg(any(test, feature = "test-support"))]
            RequestHandleInner::Channel(command_tx) => {
                let (response_tx, response_rx) = oneshot::channel();
                command_tx
                    .send(InProcessCommand::RejectServerRequest {
                        request_id,
                        error,
                        response_tx,
                    })
                    .await
                    .map_err(|_| {
                        IoError::new(
                            ErrorKind::BrokenPipe,
                            "in-process app-server worker channel is closed",
                        )
                    })?;
                response_rx.await.map_err(|_| {
                    IoError::new(
                        ErrorKind::BrokenPipe,
                        "in-process app-server reject channel is closed",
                    )
                })?
            }
        }
    }

    pub async fn request(&self, mut request: ClientRequest) -> IoResult<RequestResult> {
        match &self.inner {
            RequestHandleInner::Direct {
                sender,
                prefer_search_mcp,
            } => {
                if *prefer_search_mcp {
                    apply_search_preference(&mut request);
                }
                sender.request(request).await
            }
            #[cfg(any(test, feature = "test-support"))]
            RequestHandleInner::Channel(command_tx) => {
                let (response_tx, response_rx) = oneshot::channel();
                command_tx
                    .send(InProcessCommand::Request {
                        request: Box::new(request),
                        response_tx,
                    })
                    .await
                    .map_err(|_| {
                        IoError::new(
                            ErrorKind::BrokenPipe,
                            "in-process app-server worker channel is closed",
                        )
                    })?;
                response_rx.await.map_err(|_| {
                    IoError::new(
                        ErrorKind::BrokenPipe,
                        "in-process app-server request channel is closed",
                    )
                })?
            }
        }
    }

    pub async fn request_typed<T>(&self, request: ClientRequest) -> Result<T, TypedRequestError>
    where
        T: DeserializeOwned,
    {
        let method = request.method_name();
        let response = self.request(request).await;
        decode_typed_response(method, response)
    }
}

// Apply once at dispatch so auxiliary CLI launches follow the same preference.
fn apply_search_preference(request: &mut ClientRequest) {
    let choice = match request {
        ClientRequest::ThreadStart { params, .. } => {
            // Temporary structured requests intentionally have no environments.
            if matches!(params.thread_source, Some(ThreadSource::Feature(_)))
                && params.environments.as_ref().is_some_and(Vec::is_empty)
            {
                return;
            }
            &mut params.use_search_mcp
        }
        ClientRequest::ThreadResume { params, .. } => &mut params.use_search_mcp,
        // Prediction forks inherit the parent's config and reject launch overrides.
        ClientRequest::ThreadFork { params, .. } if !params.experimental_prediction_mode => {
            &mut params.use_search_mcp
        }
        _ => return,
    };
    choice.get_or_insert(true);
}

#[cfg(test)]
mod tests {
    mod cli_search_tests;
    mod progress_tests;
    use super::*;
    use omc_app_server_protocol::ConfigRequirementsReadResponse;
    use omc_app_server_protocol::ServerNotification;
    use omc_app_server_protocol::ServerRequest;
    use omc_app_server_protocol::SessionSource as ApiSessionSource;
    use omc_app_server_protocol::ThreadSettingsUpdateParams;
    use omc_app_server_protocol::ThreadSettingsUpdateResponse;
    use omc_app_server_protocol::ThreadStartParams;
    use omc_app_server_protocol::ThreadStartResponse;
    use omc_app_server_protocol::ToolRequestUserInputParams;
    use omc_core::config::ConfigBuilder;
    use omc_core::init_state_db;
    use omc_protocol::config_types::Personality;
    use futures::poll;
    use pretty_assertions::assert_eq;
    use std::ops::Deref;
    use std::path::Path;
    use tempfile::TempDir;
    use tokio::time::Duration;
    use tokio::time::timeout;

    async fn build_test_config() -> Config {
        match ConfigBuilder::default().build().await {
            Ok(config) => config,
            Err(_) => Config::load_default_with_cli_overrides(Vec::new())
                .await
                .expect("default config should load"),
        }
    }

    async fn build_test_config_for_codex_home(codex_home: &Path) -> Config {
        match ConfigBuilder::default()
            .codex_home(codex_home.to_path_buf())
            .build()
            .await
        {
            Ok(config) => config,
            Err(_) => Config::load_default_with_cli_overrides_for_codex_home(
                codex_home.to_path_buf(),
                Vec::new(),
            )
            .await
            .expect("default config should load"),
        }
    }

    struct TestClient {
        _codex_home: TempDir,
        client: AppServerClient,
    }

    impl Deref for TestClient {
        type Target = AppServerClient;

        fn deref(&self) -> &Self::Target {
            &self.client
        }
    }

    impl TestClient {
        async fn shutdown(self) -> IoResult<()> {
            self.client.shutdown().await
        }
    }

    async fn start_test_client_with_options(
        session_source: SessionSource,
        channel_capacity: usize,
        enabled_features: &[Feature],
    ) -> TestClient {
        let codex_home = TempDir::new().expect("temp dir");
        let mut config = build_test_config_for_codex_home(codex_home.path()).await;
        for &feature in enabled_features {
            config.features.enable(feature).unwrap();
        }
        let config = Arc::new(config);
        let state_db = init_state_db(config.as_ref())
            .await
            .expect("state db should initialize for in-process test");
        let client = AppServerClient::start(InProcessClientStartArgs {
            required_human_approval: false,
            arg0_paths: Arg0DispatchPaths::default(),
            config,
            cli_overrides: Vec::new(),
            loader_overrides: LoaderOverrides::default(),
            strict_config: false,
            cloud_config_bundle: CloudConfigBundleLoader::default(),
            embedded_network_policy: Default::default(),
            log_db: None,
            state_db: Some(state_db),
            environment_manager: Arc::new(EnvironmentManager::default_for_tests()),
            config_warnings: Vec::new(),
            session_source,
            enable_codex_api_key_env: false,
            client_name: "codex-app-server-client-test".to_string(),
            client_version: "0.0.0-test".to_string(),
            experimental_api: true,
            mcp_server_openai_form_elicitation: false,
            opt_out_notification_methods: Vec::new(),
            channel_capacity,
        })
        .await
        .expect("in-process app-server client should start");

        TestClient {
            _codex_home: codex_home,
            client,
        }
    }

    async fn start_test_client(session_source: SessionSource) -> TestClient {
        start_test_client_with_options(session_source, DEFAULT_IN_PROCESS_CHANNEL_CAPACITY, &[])
            .await
    }

    #[tokio::test]
    async fn typed_request_drop_cancels_waiting_send_and_reply() {
        let (command_tx, mut commands) = mpsc::channel(/*buffer*/ 1);
        let handle = AppServerRequestHandle {
            inner: RequestHandleInner::Channel(command_tx),
        };
        let request = ClientRequest::ConfigRequirementsRead {
            request_id: RequestId::String("typed-request".to_string()),
            params: None,
        };
        let mut pending = Box::pin(handle.request_typed::<serde_json::Value>(request.clone()));
        assert!(matches!(
            commands.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert!(poll!(&mut pending).is_pending());
        let mut blocked = Box::pin(handle.request_typed::<serde_json::Value>(request.clone()));
        assert!(poll!(&mut blocked).is_pending());
        drop(blocked);

        let InProcessCommand::Request {
            request: sent,
            response_tx,
        } = commands.try_recv().expect("first request should be queued")
        else {
            panic!("expected request command");
        };
        assert_eq!(*sent, request);
        assert!(!response_tx.is_closed());
        drop(pending);
        assert!(response_tx.is_closed());
        assert!(matches!(
            commands.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn typed_request_roundtrip_works() {
        let TestClient {
            _codex_home,
            client,
        } = start_test_client(SessionSource::Exec).await;
        assert_eq!(
            (client.platform_family(), client.platform_os()),
            (Some(std::env::consts::FAMILY), Some(std::env::consts::OS))
        );
        let _response: ConfigRequirementsReadResponse = client
            .request_typed(ClientRequest::ConfigRequirementsRead {
                request_id: RequestId::Integer(1),
                params: None,
            })
            .await
            .expect("typed request should succeed");
        client.shutdown().await.expect("shutdown should complete");
    }

    #[tokio::test]
    async fn typed_request_reports_json_rpc_errors() {
        let client = start_test_client(SessionSource::Exec).await;
        let err = client
            .request_typed::<ConfigRequirementsReadResponse>(ClientRequest::ThreadRead {
                request_id: RequestId::Integer(99),
                params: omc_app_server_protocol::ThreadReadParams {
                    thread_id: "missing-thread".to_string(),
                    include_turns: false,
                },
            })
            .await
            .expect_err("missing thread should return a JSON-RPC error");
        assert!(
            err.to_string().starts_with("thread/read failed:"),
            "expected method-qualified JSON-RPC failure message"
        );
        client.shutdown().await.expect("shutdown should complete");
    }

    #[tokio::test]
    async fn caller_provided_session_source_is_applied() {
        for (session_source, expected_source) in [
            (SessionSource::Exec, ApiSessionSource::Exec),
            (SessionSource::Cli, ApiSessionSource::Cli),
        ] {
            let client = start_test_client(session_source).await;
            let parsed: ThreadStartResponse = client
                .request_typed(ClientRequest::ThreadStart {
                    request_id: RequestId::Integer(2),
                    params: ThreadStartParams {
                        ephemeral: Some(true),
                        ..ThreadStartParams::default()
                    },
                })
                .await
                .expect("thread/start should succeed");
            assert_eq!(parsed.thread.source, expected_source);
            client.shutdown().await.expect("shutdown should complete");
        }
    }

    #[tokio::test]
    async fn threads_started_via_app_server_are_visible_through_typed_requests() {
        let client = start_test_client(SessionSource::Cli).await;

        let response: ThreadStartResponse = client
            .request_typed(ClientRequest::ThreadStart {
                request_id: RequestId::Integer(3),
                params: ThreadStartParams {
                    ephemeral: Some(true),
                    ..ThreadStartParams::default()
                },
            })
            .await
            .expect("thread/start should succeed");
        let read = client
            .request_typed::<omc_app_server_protocol::ThreadReadResponse>(
                ClientRequest::ThreadRead {
                    request_id: RequestId::Integer(4),
                    params: omc_app_server_protocol::ThreadReadParams {
                        thread_id: response.thread.id.clone(),
                        include_turns: false,
                    },
                },
            )
            .await
            .expect("thread/read should return the newly started thread");
        assert_eq!(read.thread.id, response.thread.id);

        client.shutdown().await.expect("shutdown should complete");
    }

    #[tokio::test]
    async fn tiny_channel_capacity_still_supports_request_roundtrip() {
        let client =
            start_test_client_with_options(SessionSource::Exec, /*channel_capacity*/ 1, &[]).await;
        let _response: ConfigRequirementsReadResponse = client
            .request_typed(ClientRequest::ConfigRequirementsRead {
                request_id: RequestId::Integer(1),
                params: None,
            })
            .await
            .expect("typed request should succeed");
        client.shutdown().await.expect("shutdown should complete");
    }

    #[tokio::test]
    async fn unread_lossless_notifications_do_not_block_in_process_requests() {
        let mut client =
            start_test_client_with_options(SessionSource::Cli, /*channel_capacity*/ 1, &[]).await;
        let thread: ThreadStartResponse = client
            .request_typed(ClientRequest::ThreadStart {
                request_id: RequestId::Integer(1),
                params: ThreadStartParams {
                    ephemeral: Some(true),
                    personality: Some(Personality::None),
                    ..ThreadStartParams::default()
                },
            })
            .await
            .expect("thread/start should succeed");
        let request_handle = client.request_handle();

        timeout(Duration::from_secs(2), async {
            for (index, personality) in [
                Personality::Friendly,
                Personality::Pragmatic,
                Personality::Friendly,
                Personality::Pragmatic,
            ]
            .into_iter()
            .enumerate()
            {
                let _: ThreadSettingsUpdateResponse = request_handle
                    .request_typed(ClientRequest::ThreadSettingsUpdate {
                        request_id: RequestId::Integer((index + 2) as i64),
                        params: ThreadSettingsUpdateParams {
                            thread_id: thread.thread.id.clone(),
                            personality: Some(personality),
                            ..ThreadSettingsUpdateParams::default()
                        },
                    })
                    .await
                    .expect("thread/settings/update should succeed");
            }

            let _: ConfigRequirementsReadResponse = request_handle
                .request_typed(ClientRequest::ConfigRequirementsRead {
                    request_id: RequestId::Integer(10),
                    params: None,
                })
                .await
                .expect("configuration request should succeed");
        })
        .await
        .expect("unread lossless notifications must not block app-server requests");

        let mut personalities = Vec::new();
        timeout(Duration::from_secs(2), async {
            while personalities.len() < 4 {
                if let Some(AppServerEvent::ServerNotification(notification)) =
                    client.client.next_event().await
                    && let ServerNotification::ThreadSettingsUpdated(notification) =
                        notification.as_ref()
                {
                    personalities.push(notification.thread_settings.personality);
                }
            }
        })
        .await
        .expect("queued settings notifications should remain readable");
        assert_eq!(
            personalities,
            vec![
                Some(Personality::Friendly),
                Some(Personality::Pragmatic),
                Some(Personality::Friendly),
                Some(Personality::Pragmatic),
            ]
        );

        client.shutdown().await.expect("shutdown should complete");
    }

    #[test]
    fn typed_request_error_exposes_sources() {
        let transport = TypedRequestError::Transport {
            method: "config/read".to_string(),
            source: IoError::new(ErrorKind::BrokenPipe, "closed"),
        };
        assert_eq!(std::error::Error::source(&transport).is_some(), true);

        let server = TypedRequestError::Server {
            method: "thread/read".to_string(),
            source: JSONRPCErrorError {
                code: -32603,
                data: Some(serde_json::json!({"detail": "config lock mismatch"})),
                message: "internal".to_string(),
            },
        };
        assert_eq!(std::error::Error::source(&server).is_some(), false);
        assert_eq!(
            server.to_string(),
            "thread/read failed: internal (code -32603), data: {\"detail\":\"config lock mismatch\"}"
        );

        let deserialize = TypedRequestError::Deserialize {
            method: "thread/start".to_string(),
            source: serde_json::from_str::<u32>("\"nope\"")
                .expect_err("invalid integer should return deserialize error"),
        };
        assert_eq!(std::error::Error::source(&deserialize).is_some(), true);
    }

    #[tokio::test]
    async fn next_event_surfaces_lagged_markers() {
        let (mut client, _commands, event_tx) = AppServerClient::channel(/*capacity*/ 1);
        event_tx
            .send(InProcessServerEvent::Lagged { skipped: 3 })
            .expect("lagged marker should enqueue");
        drop(event_tx);

        let event = timeout(Duration::from_secs(2), client.next_event())
            .await
            .expect("lagged marker should arrive before timeout");
        assert!(matches!(event, Some(AppServerEvent::Lagged { skipped: 3 })));

        drop(_commands);
        client.shutdown().await.expect("shutdown should complete");
    }

    #[tokio::test]
    async fn runtime_start_args_forward_environment_manager_and_openai_form_capability() {
        let config = Arc::new(build_test_config().await);
        let environment_manager = Arc::new(
            EnvironmentManager::create_for_tests(
                Some("ws://127.0.0.1:8765".to_string()),
                Some(
                    ExecServerRuntimeOptions::new(
                        std::env::current_exe().expect("current exe"),
                        /*codex_linux_sandbox_exe*/ None,
                    )
                    .expect("runtime paths"),
                ),
            )
            .await,
        );

        let runtime_args = InProcessClientStartArgs {
            required_human_approval: false,
            arg0_paths: Arg0DispatchPaths::default(),
            config: config.clone(),
            cli_overrides: Vec::new(),
            loader_overrides: LoaderOverrides::default(),
            strict_config: false,
            cloud_config_bundle: CloudConfigBundleLoader::default(),
            embedded_network_policy: Default::default(),
            log_db: None,
            state_db: None,
            environment_manager: environment_manager.clone(),
            config_warnings: Vec::new(),
            session_source: SessionSource::Exec,
            enable_codex_api_key_env: false,
            client_name: "codex-app-server-client-test".to_string(),
            client_version: "0.0.0-test".to_string(),
            experimental_api: true,
            mcp_server_openai_form_elicitation: true,
            opt_out_notification_methods: Vec::new(),
            channel_capacity: DEFAULT_IN_PROCESS_CHANNEL_CAPACITY,
        }
        .into_runtime_start_args();

        assert_eq!(runtime_args.config, config);
        assert!(
            runtime_args
                .initialize
                .capabilities
                .expect("initialize capabilities")
                .mcp_server_openai_form_elicitation
        );
        assert!(Arc::ptr_eq(
            &runtime_args.environment_manager,
            &environment_manager
        ));
        assert!(
            runtime_args
                .environment_manager
                .default_environment()
                .expect("default environment")
                .is_remote()
        );
    }

    #[tokio::test]
    async fn shutdown_completes_promptly_without_retained_managers() {
        let client = start_test_client(SessionSource::Cli).await;

        timeout(Duration::from_secs(1), client.shutdown())
            .await
            .expect("shutdown should not wait for the 5s fallback timeout")
            .expect("shutdown should complete");
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_waits_for_in_process_drain() {
        use std::sync::atomic::AtomicBool;
        use std::sync::atomic::Ordering;

        let (command_tx, mut command_rx) = mpsc::channel(1);
        let (_event_tx, event_rx) = event_queue::channel(/*progress_capacity*/ 1);
        let completed = Arc::new(AtomicBool::new(false));
        let worker_completed = Arc::clone(&completed);
        let worker_handle = tokio::spawn(async move {
            let response_tx = match command_rx.recv().await {
                Some(InProcessCommand::Shutdown { response_tx }) => response_tx,
                _ => panic!("expected shutdown command"),
            };
            tokio::time::sleep(Duration::from_secs(30)).await;
            worker_completed.store(true, Ordering::Release);
            let _ = response_tx.send(Ok(()));
        });
        let client = AppServerClient {
            inner: ClientInner::Channel {
                command_tx,
                thread_permissions_reader: ThreadPermissionsReader::default(),
                event_rx,
                worker_handle: Some(worker_handle),
            },
        };

        client.shutdown().await.expect("shutdown should complete");
        assert!(completed.load(Ordering::Acquire));
    }
}
