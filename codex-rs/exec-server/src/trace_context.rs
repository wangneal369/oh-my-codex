use http::HeaderMap;
use http::HeaderValue;

pub(crate) fn current_rendezvous_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (header, variable) in [
        ("x-cluster-name", "OPENAI_CLUSTER"),
        ("x-openai-internal-caller", "DD_SERVICE"),
    ] {
        if let Ok(value) = std::env::var(variable)
            && !value.is_empty()
            && let Ok(value) = HeaderValue::try_from(value)
        {
            headers.insert(header, value);
        }
    }
    headers
}
