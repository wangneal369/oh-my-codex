//! Optional local app-server connection for best-effort board notifications.
//! Requests share the client's reply routing without holding the connection-cache lock.
//! Disconnected or cancelled transports are replaced for new notices, never replayed.

use anyhow::Context;
use codex_app_server_protocol::ClientInfo;
use codex_app_server_protocol::ClientNotification;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::InitializeCapabilities;
use codex_app_server_protocol::InitializeParams;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::JSONRPCMessage;
use codex_app_server_protocol::MESSAGE_BOARD_CLIENT_NAME;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ThreadInjectItemsParams;
use codex_message_board::NotificationDelivery;
use codex_message_board::PostPreview;
use codex_protocol::AgentPath;
use codex_protocol::ThreadId;
use codex_protocol::error::CodexErr;
use codex_protocol::protocol::InterAgentCommunication;
use futures::SinkExt;
use futures::StreamExt;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::OnceCell;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;
use url::Url;

#[cfg(test)]
#[path = "app_server_tests.rs"]
mod tests;

type RpcResult = Result<serde_json::Value, JSONRPCErrorError>;

struct PendingRequest {
    request_id: RequestId,
    payload: String,
    response_tx: oneshot::Sender<RpcResult>,
}

struct Connection {
    requests: mpsc::UnboundedSender<PendingRequest>,
    closed: CancellationToken,
    _worker: AbortOnDropHandle<()>,
}

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Shared local app-server connection for bounded, queue-only board notifications.
/// The caller must validate the recipient's membership before delivering a notice.
pub struct AppServerNotifications {
    url: Url,
    connection: Mutex<Arc<OnceCell<Connection>>>,
}

impl AppServerNotifications {
    /// Connects to a loopback WebSocket endpoint using a minimal local JSON-RPC client.
    pub async fn connect(url: Url) -> anyhow::Result<Self> {
        anyhow::ensure!(
            url.scheme() == "ws"
                && match url.host() {
                    Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                    Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                    Some(url::Host::Domain(host)) => host == "localhost",
                    None => false,
                }
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "--app-server requires a loopback ws:// URL without credentials"
        );
        let connection = timeout(REQUEST_TIMEOUT, connect(&url))
            .await
            .context("app-server initialization timed out")??;
        Ok(Self {
            url,
            connection: Mutex::new(Arc::new(OnceCell::from(connection))),
        })
    }

    /// Delivers the existing post preview through `thread/inject_items`.
    /// Notices retain the 1,024-byte budget and are never replayed after failure.
    pub async fn notify(
        &self,
        recipient: ThreadId,
        path: AgentPath,
        post: PostPreview,
    ) -> codex_protocol::error::Result<NotificationDelivery> {
        let notice = InterAgentCommunication::new(
            post.metadata.author.clone(),
            path,
            Vec::new(),
            post.notification_text(),
            /*trigger_turn*/ false,
        );
        self.inject(recipient, notice)
            .await
            .map_err(|error| CodexErr::Io(std::io::Error::other(error)))?;
        Ok(NotificationDelivery::Accepted)
    }

    async fn inject(
        &self,
        recipient: ThreadId,
        notice: InterAgentCommunication,
    ) -> anyhow::Result<()> {
        // Match the existing remote-board limit, including both routing paths.
        anyhow::ensure!(
            notice.content.len() + notice.author.as_str().len() + notice.recipient.as_str().len()
                <= 1024,
            "remote board notice exceeds the context budget"
        );
        timeout(REQUEST_TIMEOUT, async {
            let slot = {
                let mut slot = self
                    .connection
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if slot
                    .get()
                    .is_some_and(|connection| connection.closed.is_cancelled())
                {
                    *slot = Arc::new(OnceCell::new());
                }
                Arc::clone(&slot)
            };
            // Coalesce reconnects without serializing requests on a healthy client.
            let connection = slot.get_or_try_init(|| connect(&self.url)).await?;
            let failed = connection.closed.clone().drop_guard();
            let request_id = RequestId::String(uuid::Uuid::new_v4().to_string());
            let request = ClientRequest::ThreadInjectItems {
                request_id: request_id.clone(),
                params: ThreadInjectItemsParams {
                    thread_id: recipient.to_string(),
                    items: vec![serde_json::to_value(notice.to_model_input_item())?],
                },
            };
            let payload = serde_json::to_string(&request)?;
            let (response_tx, response_rx) = oneshot::channel();
            connection
                .requests
                .send(PendingRequest {
                    request_id,
                    payload,
                    response_tx,
                })
                .map_err(|_| anyhow::anyhow!("app-server notification connection failed"))?;
            let response = response_rx
                .await
                .map_err(|_| anyhow::anyhow!("app-server notification connection failed"))?;
            // A remote rejection still has a matched reply and a usable transport.
            failed.disarm();
            response.map_err(|error| {
                anyhow::anyhow!("app-server rejected request (code {})", error.code)
            })?;
            Ok(())
        })
        .await
        .context("app-server notification timed out")?
    }
}

async fn connect(url: &Url) -> anyhow::Result<Connection> {
    let (mut socket, _) = connect_async(url.as_str())
        .await
        .map_err(|_| anyhow::anyhow!("failed to connect to the local app-server"))?;

    let init_id = RequestId::String(uuid::Uuid::new_v4().to_string());
    let init_request = ClientRequest::Initialize {
        request_id: init_id.clone(),
        params: InitializeParams {
            client_info: ClientInfo {
                name: MESSAGE_BOARD_CLIENT_NAME.into(),
                title: None,
                version: env!("CARGO_PKG_VERSION").into(),
            },
            capabilities: Some(InitializeCapabilities {
                experimental_api: true,
                required_human_approval: false,
                explicit_gateway_oauth: false,
                request_attestation: false,
                extensions: None,
                opt_out_notification_methods: None,
                mcp_server_openai_form_elicitation: false,
            }),
        },
    };
    socket
        .send(Message::Text(serde_json::to_string(&init_request)?.into()))
        .await
        .map_err(|_| anyhow::anyhow!("failed to connect to the local app-server"))?;

    while let Some(frame) = socket.next().await {
        let frame =
            frame.map_err(|_| anyhow::anyhow!("failed to connect to the local app-server"))?;
        let text = match frame {
            Message::Text(text) => text,
            Message::Ping(payload) => {
                let _ = socket.send(Message::Pong(payload)).await;
                continue;
            }
            Message::Pong(_) => continue,
            Message::Close(_) => {
                anyhow::bail!("failed to connect to the local app-server");
            }
            Message::Binary(_) | Message::Frame(_) => continue,
        };
        let Ok(message) = serde_json::from_str::<JSONRPCMessage>(text.as_str()) else {
            continue;
        };
        match message {
            JSONRPCMessage::Response(response) if response.id == init_id => break,
            JSONRPCMessage::Error(error) if error.id == init_id => {
                anyhow::bail!("failed to connect to the local app-server");
            }
            JSONRPCMessage::Request(_) => {
                anyhow::bail!("failed to connect to the local app-server");
            }
            _ => continue,
        }
    }

    let initialized = ClientNotification::Initialized;
    socket
        .send(Message::Text(serde_json::to_string(&initialized)?.into()))
        .await
        .map_err(|_| anyhow::anyhow!("failed to connect to the local app-server"))?;

    let (requests_tx, mut requests_rx) = mpsc::unbounded_channel::<PendingRequest>();
    let closed = CancellationToken::new();
    let disconnected = closed.clone();
    let worker = AbortOnDropHandle::new(tokio::spawn(async move {
        let mut pending: HashMap<RequestId, oneshot::Sender<RpcResult>> = HashMap::new();
        loop {
            tokio::select! {
                _ = disconnected.cancelled() => break,
                outgoing = requests_rx.recv() => {
                    let Some(request) = outgoing else {
                        break;
                    };
                    if socket.send(Message::Text(request.payload.into())).await.is_err() {
                        break;
                    }
                    pending.insert(request.request_id, request.response_tx);
                }
                incoming = socket.next() => {
                    let Some(Ok(frame)) = incoming else {
                        break;
                    };
                    match frame {
                        Message::Text(text) => {
                            let Ok(message) = serde_json::from_str::<JSONRPCMessage>(text.as_str()) else {
                                continue;
                            };
                            match message {
                                JSONRPCMessage::Response(response) => {
                                    if let Some(tx) = pending.remove(&response.id) {
                                        let _ = tx.send(Ok(response.result));
                                    }
                                }
                                JSONRPCMessage::Error(error) => {
                                    if let Some(tx) = pending.remove(&error.id) {
                                        let _ = tx.send(Err(error.error));
                                    }
                                }
                                JSONRPCMessage::Request(_) => break,
                                JSONRPCMessage::Notification(_) => continue,
                            }
                        }
                        Message::Ping(payload) => {
                            if socket.send(Message::Pong(payload)).await.is_err() {
                                break;
                            }
                        }
                        Message::Close(_) => break,
                        Message::Pong(_) | Message::Binary(_) | Message::Frame(_) => continue,
                    }
                }
            }
        }
        disconnected.cancel();
        let _ = socket.close(None).await;
    }));

    Ok(Connection {
        requests: requests_tx,
        closed,
        _worker: worker,
    })
}
