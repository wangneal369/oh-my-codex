//! Carries request-local W3C snapshots through RMCP's background transport queues.
//! Metadata does not retain caller spans or change the SDK's cursor-based cache keys.

use std::future::Future;

use omc_protocol::protocol::W3cTraceContext;
use http::HeaderMap;
use http::HeaderValue;
use rmcp::model::CustomRequest;
use rmcp::model::PaginatedRequestParams;
use rmcp::model::RequestMetaObject;
use serde_json::Value;
use tracing::Span;

tokio::task_local! {
    static CURRENT_REQUEST_TRACE: McpRequestTrace;
}

/// A request-scoped W3C fallback for MCP work when no tracing layer is installed.
#[derive(Clone)]
pub struct McpRequestTrace {
    trace: Option<W3cTraceContext>,
    parent: Span,
}

impl McpRequestTrace {
    /// Retains the inbound carrier; active spans take precedence when tracing is enabled.
    pub fn from_w3c(trace: Option<W3cTraceContext>) -> Self {
        Self {
            trace,
            parent: Span::current(),
        }
    }

    /// Captures the fallback for an explicitly spawned child task.
    pub fn current() -> Self {
        Self {
            trace: CURRENT_REQUEST_TRACE
                .try_with(|current| current.trace.clone())
                .unwrap_or_default(),
            parent: Span::current(),
        }
    }

    #[tracing::instrument(name = "mcp.request", parent = &self.parent, skip_all)]
    pub async fn scope<F: Future>(self, future: F) -> F::Output {
        CURRENT_REQUEST_TRACE.scope(self, future).await
    }
}

pub(crate) fn current_w3c_trace_context() -> Option<W3cTraceContext> {
    McpRequestTrace::current().trace
}

/// Reads metadata from an SDK-serialized message, where envelope extensions have
/// already been merged with params._meta and take precedence on key conflicts.
/// Unlike RMCP's GetMeta, this also includes metadata supplied in typed params.
fn merged_request_meta(message: &Value) -> Option<&serde_json::Map<String, Value>> {
    message.pointer("/params/_meta").and_then(Value::as_object)
}

pub(crate) fn with_current_trace(mut meta: Option<RequestMetaObject>) -> Option<RequestMetaObject> {
    if let Some(trace) = current_w3c_trace_context() {
        let meta = meta.get_or_insert_default();
        if let Some(traceparent) = trace.traceparent {
            meta.set_traceparent(traceparent);
        }
        // A supplied tracestate must not be paired with a different caller's parent.
        meta.remove("tracestate");
        if let Some(tracestate) = trace.tracestate {
            meta.set_tracestate(tracestate);
        }
    }
    meta
}

pub(crate) fn traced_pagination(
    mut params: Option<PaginatedRequestParams>,
) -> Option<PaginatedRequestParams> {
    let meta = with_current_trace(params.as_mut().and_then(|params| params.meta.take()));
    if params.is_none() && meta.is_none() {
        return None;
    }
    let mut params = params.unwrap_or_default();
    params.meta = meta;
    Some(params)
}

pub(crate) fn traced_custom_request(method: &str, params: Option<Value>) -> CustomRequest {
    let mut request = CustomRequest::new(method, params);
    let existing_meta = request
        .params
        .as_mut()
        .and_then(|params| params.get_mut("_meta"))
        .and_then(Value::as_object_mut)
        .map(std::mem::take)
        .map(RequestMetaObject::from);
    if let Some(meta) = with_current_trace(existing_meta) {
        // Move valid metadata into the canonical SDK extension slot. Otherwise
        // its merge could retain an old params.tracestate beside the new parent.
        request.extensions.insert(meta);
    }
    request
}

pub(crate) fn request_span_and_trace_headers(
    message: &Value,
    headers: &mut HeaderMap,
    handshake_trace: Option<&W3cTraceContext>,
) -> Span {
    let trace = merged_request_meta(message)
        .map(|meta| W3cTraceContext {
            traceparent: meta
                .get("traceparent")
                .and_then(Value::as_str)
                .map(str::to_owned),
            tracestate: meta
                .get("tracestate")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
        .filter(|trace| trace.traceparent.is_some())
        .or_else(|| handshake_trace.filter(|trace| trace.traceparent.is_some()).cloned());
    let Some(trace) = trace else {
        return Span::none();
    };
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let span = tracing::info_span!("mcp.http.request", mcp.method = method);
    for (name, value) in [
        ("traceparent", trace.traceparent),
        ("tracestate", trace.tracestate),
    ] {
        if let Some(value) = value.and_then(|value| HeaderValue::from_str(&value).ok()) {
            headers.insert(name, value);
        } else {
            headers.remove(name);
        }
    }
    span
}

#[cfg(test)]
#[path = "trace_context_tests.rs"]
mod tests;
