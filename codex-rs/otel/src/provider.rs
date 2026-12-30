use std::error::Error;
use std::io;
use std::time::Duration;

use tracing_subscriber::Layer;
use tracing_subscriber::layer::Identity;
use tracing_subscriber::registry::LookupSpan;

use crate::config::OtelSettings;
use crate::metrics::MetricsClient;

/// No-op provider stub. Always disables log, trace, and metric export.
#[derive(Default)]
pub struct OtelProvider;

impl OtelProvider {
    pub fn shutdown(&self) {}

    pub async fn shutdown_with_timeout(self, _timeout: Duration) -> io::Result<()> {
        Ok(())
    }

    pub fn try_new(settings: &OtelSettings) -> Result<Option<Self>, Box<dyn Error>> {
        crate::config::validate_span_attributes(&settings.span_attributes)?;
        crate::trace_context::validate_tracestate_entries(&settings.tracestate)?;
        crate::config::validate_resource_attributes(&settings.resource_attributes)?;
        Ok(None)
    }

    pub fn try_new_for_process(settings: &OtelSettings) -> Result<Option<Self>, Box<dyn Error>> {
        Self::try_new(settings)
    }

    pub fn try_new_http_traces(settings: &OtelSettings) -> Result<Option<Self>, Box<dyn Error>> {
        Self::try_new(settings)
    }

    pub fn try_new_http_metrics(settings: &OtelSettings) -> Result<Option<Self>, Box<dyn Error>> {
        Self::try_new(settings)
    }

    pub fn logger_layer<S>(&self) -> Option<impl Layer<S> + Send + Sync>
    where
        S: tracing::Subscriber + for<'span> LookupSpan<'span> + Send + Sync,
    {
        Option::<Identity>::None
    }

    pub fn logger_export_layer<S>(&self) -> Option<impl Layer<S> + Send + Sync>
    where
        S: tracing::Subscriber + for<'span> LookupSpan<'span> + Send + Sync,
    {
        Option::<Identity>::None
    }

    pub fn tracing_layer<S>(&self) -> Option<impl Layer<S> + Send + Sync>
    where
        S: tracing::Subscriber + for<'span> LookupSpan<'span> + Send + Sync,
    {
        Option::<Identity>::None
    }

    pub fn reloadable_tracing_layer<S>(_service_name: &'static str) -> impl Layer<S> + Send + Sync
    where
        S: tracing::Subscriber + for<'span> LookupSpan<'span> + Send + Sync,
    {
        Identity::new()
    }

    pub fn codex_export_filter(_meta: &tracing::Metadata<'_>) -> bool {
        false
    }

    pub fn log_export_filter(_meta: &tracing::Metadata<'_>) -> bool {
        false
    }

    pub fn trace_export_filter(_meta: &tracing::Metadata<'_>) -> bool {
        false
    }

    pub fn metrics(&self) -> Option<&MetricsClient> {
        None
    }
}

pub struct BlockingHttpService<'a> {
    pub environment: &'a str,
    pub name: &'a str,
    pub version: &'a str,
}

pub enum BlockingMetricsDestination<'a> {
    Statsig,
    OtlpJson(&'a str),
}

impl BlockingHttpService<'_> {
    pub fn traces(&self, _endpoint: &str) -> Result<OtelProvider, Box<dyn Error>> {
        Err("OTLP/HTTP trace exporter is disabled".into())
    }

    pub fn metrics(
        &self,
        _destination: BlockingMetricsDestination<'_>,
    ) -> Result<Option<OtelProvider>, Box<dyn Error>> {
        Ok(None)
    }
}
