//! Unbounded event queue for local in-process clients with bounded MCP progress coalescing.
//!
//! Only optional MCP progress is bounded. The first update reserves a queue position
//! between item start and completion, and later updates replace its message in place.

use super::InProcessServerEvent;
use omc_app_server_protocol::ServerNotification;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use tokio::sync::mpsc;

type CallKey = (String, String, String);
type Pending = Arc<Mutex<HashMap<CallKey, String>>>;

pub(crate) struct Sender {
    tx: mpsc::UnboundedSender<InProcessServerEvent>,
    pending: Pending,
    progress_capacity: usize,
}

pub(crate) struct Receiver {
    rx: mpsc::UnboundedReceiver<InProcessServerEvent>,
    pending: Pending,
}

pub(crate) fn channel(progress_capacity: usize) -> (Sender, Receiver) {
    let (tx, rx) = mpsc::unbounded_channel();
    let pending = Pending::default();
    let sender = Sender {
        tx,
        pending: Arc::clone(&pending),
        progress_capacity,
    };
    (sender, Receiver { rx, pending })
}

fn progress(event: &mut InProcessServerEvent) -> Option<(CallKey, &mut String)> {
    if let InProcessServerEvent::ServerNotification(notification) = event
        && let ServerNotification::McpToolCallProgress(update) = notification.as_mut()
    {
        let key = (
            update.thread_id.clone(),
            update.turn_id.clone(),
            update.item_id.clone(),
        );
        return Some((key, &mut update.message));
    }
    None
}

impl Sender {
    pub(crate) fn send(
        &self,
        mut event: InProcessServerEvent,
    ) -> Result<(), mpsc::error::SendError<InProcessServerEvent>> {
        if let Some((key, message)) = progress(&mut event) {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            if pending.len() >= self.progress_capacity && !pending.contains_key(&key) {
                return Ok(());
            }
            if pending.insert(key, std::mem::take(message)).is_some() {
                return Ok(());
            }
        }
        self.tx.send(event)
    }
}

impl Receiver {
    pub(crate) async fn recv(&mut self) -> Option<InProcessServerEvent> {
        let mut event = self.rx.recv().await?;
        if let Some((key, message)) = progress(&mut event) {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            *message = pending.remove(&key).unwrap_or_default();
        }
        Some(event)
    }
}
