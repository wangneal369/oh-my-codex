use std::collections::BTreeMap;

use codex_protocol::protocol::W3cTraceContext;
use tracing::Span;

/// Opaque no-op trace context type (replaces `opentelemetry::Context`).
#[derive(Clone, Debug, Default)]
pub struct TraceContext;

/// Opaque no-op span link type (replaces `opentelemetry::trace::SpanContext`).
#[derive(Clone, Debug, Default)]
pub struct SpanLink;

impl SpanLink {
    pub fn verified_callback_parent(&self, _traceparent: &str) -> Option<TraceContext> {
        None
    }

    pub fn capture(_span: &Span) -> Option<Self> {
        None
    }

    pub fn add_to(self, _span: &Span) {}
}

pub fn current_span_w3c_trace_context() -> Option<W3cTraceContext> {
    None
}

pub fn span_w3c_trace_context(_span: &Span) -> Option<W3cTraceContext> {
    None
}

pub fn w3c_trace_context_from_context(_context: &TraceContext) -> Option<W3cTraceContext> {
    None
}

pub fn inject_span_w3c_trace_headers(_span: &Span, _headers: &mut http::HeaderMap) -> bool {
    false
}

pub fn current_span_trace_id() -> Option<String> {
    None
}

pub fn context_from_w3c_trace_context(_trace: &W3cTraceContext) -> Option<TraceContext> {
    None
}

pub fn set_parent_from_w3c_trace_context(_span: &Span, _trace: &W3cTraceContext) -> bool {
    false
}

pub fn set_parent_from_context(_span: &Span, _context: TraceContext) {}

pub fn traceparent_context_from_env() -> Option<TraceContext> {
    None
}

/// Validates configured tracestate members without depending on OpenTelemetry SDK.
pub fn validate_tracestate_entries(
    entries: &BTreeMap<String, BTreeMap<String, String>>,
) -> Result<(), Box<dyn std::error::Error>> {
    if entries.len() > 32 {
        return Err(invalid_tracestate_config(
            "too many configured tracestate members (max 32)".to_string(),
        ));
    }
    for (member_key, fields) in entries {
        validate_tracestate_member(member_key, fields)?;
    }
    Ok(())
}

/// Validates one configured tracestate member key and its encoded field value.
pub fn validate_tracestate_member(
    member_key: &str,
    fields: &BTreeMap<String, String>,
) -> Result<(), Box<dyn std::error::Error>> {
    if !is_valid_tracestate_key(member_key) {
        return Err(invalid_tracestate_config(format!(
            "invalid configured tracestate member key {member_key}"
        )));
    }
    let mut encoded = Vec::with_capacity(fields.len());
    for (field_key, value) in fields {
        if !is_configured_tracestate_field_key(field_key) {
            return Err(invalid_tracestate_config(format!(
                "invalid configured tracestate field key {member_key}.{field_key}"
            )));
        }
        if !is_configured_tracestate_field_value(value) {
            return Err(invalid_tracestate_config(format!(
                "invalid configured tracestate value for {member_key}.{field_key}"
            )));
        }
        encoded.push(format!("{field_key}:{value}"));
    }
    let value = encoded.join(";");
    if !is_header_safe_tracestate_member_value(&value) {
        return Err(invalid_tracestate_config(format!(
            "invalid configured tracestate value for {member_key}"
        )));
    }
    Ok(())
}

fn is_valid_tracestate_key(key: &str) -> bool {
    let is_lcalpha_or_digit = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let is_key_char = |b: u8| is_lcalpha_or_digit(b) || matches!(b, b'_' | b'-' | b'*' | b'/');
    if let Some((tenant, system)) = key.split_once('@') {
        !tenant.is_empty()
            && tenant.len() <= 241
            && is_lcalpha_or_digit(tenant.as_bytes()[0])
            && tenant.bytes().all(is_key_char)
            && !system.is_empty()
            && system.len() <= 14
            && system.as_bytes()[0].is_ascii_lowercase()
            && system.bytes().all(is_key_char)
    } else {
        !key.is_empty()
            && key.len() <= 256
            && key.as_bytes()[0].is_ascii_lowercase()
            && key.bytes().all(is_key_char)
    }
}

fn is_configured_tracestate_field_key(field_key: &str) -> bool {
    !field_key.is_empty()
        && field_key
            .bytes()
            .all(|byte| matches!(byte, b'!'..=b'~') && !matches!(byte, b':' | b';' | b',' | b'='))
}

fn is_configured_tracestate_field_value(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| is_tracestate_member_value_byte(byte) && byte != b';')
}

fn is_header_safe_tracestate_member_value(value: &str) -> bool {
    value.is_empty()
        || (value.bytes().all(is_tracestate_member_value_byte)
            && value.as_bytes().last().is_some_and(|byte| *byte != b' '))
}

fn is_tracestate_member_value_byte(byte: u8) -> bool {
    matches!(byte, b' '..=b'~') && !matches!(byte, b',' | b'=')
}

fn invalid_tracestate_config(message: String) -> Box<dyn std::error::Error> {
    Box::new(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        message,
    ))
}
