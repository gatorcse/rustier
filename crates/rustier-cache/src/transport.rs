use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use reqwest::{Certificate, Client, NoProxy, Proxy};
use url::Url;

/// Callback type for [`ProxyConfig::Custom`] that maps a target URL to an optional proxy URL.
pub type ProxyResolverFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Proxy routing configuration for [`crate::FileCache`] HTTP/HTTPS requests.
///
/// This type intentionally does not expose underlying HTTP client types in the public API.
#[non_exhaustive]
#[derive(Clone)]
pub enum ProxyConfig {
    /// Reads proxy settings from standard environment variables (`HTTP_PROXY`, `HTTPS_PROXY`,
    /// `NO_PROXY`, and lowercase equivalents). This is the default for [`crate::FileCache::new`].
    SystemEnv,
    /// Disables all proxy usage, ignoring ambient environment proxy variables. This is the
    /// default for [`crate::FileCache::with_location`].
    Disabled,
    /// Uses explicit HTTP/HTTPS proxy URLs and an optional `no_proxy` exclusion list, ignoring
    /// ambient environment proxy variables.
    Explicit {
        http: Option<String>,
        https: Option<String>,
        no_proxy: Option<String>,
    },
    /// Dynamically selects a proxy URL (or `None` for direct connection) for each target URL,
    /// ignoring ambient environment proxy variables.
    Custom(ProxyResolverFn),
}

impl ProxyConfig {
    /// Creates a [`ProxyConfig::Explicit`] with an HTTP proxy URL.
    #[must_use]
    pub fn explicit_http(proxy_url: impl Into<String>) -> Self {
        Self::Explicit {
            http: Some(proxy_url.into()),
            https: None,
            no_proxy: None,
        }
    }

    /// Creates a [`ProxyConfig::Explicit`] with an HTTPS proxy URL.
    #[must_use]
    pub fn explicit_https(proxy_url: impl Into<String>) -> Self {
        Self::Explicit {
            http: None,
            https: Some(proxy_url.into()),
            no_proxy: None,
        }
    }

    /// Creates a [`ProxyConfig::Custom`] from a routing closure.
    #[must_use]
    pub fn custom<F>(resolver: F) -> Self
    where
        F: Fn(&str) -> Option<String> + Send + Sync + 'static,
    {
        Self::Custom(Arc::new(resolver))
    }

    /// Sets the `no_proxy` exclusion list when `self` is [`ProxyConfig::Explicit`].
    #[must_use]
    pub fn with_no_proxy(mut self, no_proxy: impl Into<String>) -> Self {
        let value = no_proxy.into();
        let normalized = (!value.trim().is_empty()).then_some(value);
        if let Self::Explicit { no_proxy: slot, .. } = &mut self {
            *slot = normalized;
        }
        self
    }
}

fn redact_proxy_url(raw: &str) -> String {
    if let Ok(mut parsed) = Url::parse(raw)
        && (!parsed.username().is_empty() || parsed.password().is_some())
    {
        let _ = parsed.set_username("***");
        let _ = parsed.set_password(None);
        return parsed.to_string();
    }
    if let Some((scheme_and_sep, rest)) = raw.split_once("://")
        && let Some((_, host_part)) = rest.rsplit_once('@')
    {
        return format!("{scheme_and_sep}://***@{host_part}");
    }
    if let Some((_, host_part)) = raw.rsplit_once('@') {
        return format!("***@{host_part}");
    }
    raw.to_owned()
}

impl fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SystemEnv => f.write_str("SystemEnv"),
            Self::Disabled => f.write_str("Disabled"),
            Self::Explicit {
                http,
                https,
                no_proxy,
            } => {
                let redacted_http = http.as_deref().map(redact_proxy_url);
                let redacted_https = https.as_deref().map(redact_proxy_url);
                f.debug_struct("Explicit")
                    .field("http", &redacted_http)
                    .field("https", &redacted_https)
                    .field("no_proxy", no_proxy)
                    .finish()
            }
            Self::Custom(_) => f.debug_tuple("Custom").field(&"<fn>").finish(),
        }
    }
}

/// X.509 certificate bytes in PEM or DER format.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub enum CertificateInput {
    /// PEM-encoded certificate or multi-certificate bundle.
    Pem(Vec<u8>),
    /// DER-encoded single certificate.
    Der(Vec<u8>),
}

impl fmt::Debug for CertificateInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pem(bytes) => write!(f, "Pem(<{} bytes>)", bytes.len()),
            Self::Der(bytes) => write!(f, "Der(<{} bytes>)", bytes.len()),
        }
    }
}

impl CertificateInput {
    /// Wraps PEM-encoded certificate bytes (single certificate or multi-certificate bundle).
    #[must_use]
    pub fn pem(bytes: impl Into<Vec<u8>>) -> Self {
        Self::Pem(bytes.into())
    }

    /// Wraps DER-encoded certificate bytes.
    #[must_use]
    pub fn der(bytes: impl Into<Vec<u8>>) -> Self {
        Self::Der(bytes.into())
    }
}

/// TLS trust root configuration for [`crate::FileCache`] HTTPS requests.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TlsConfig {
    /// Trusts the operating system's platform certificate verifier.
    #[default]
    PlatformDefault,
    /// Merges additional root certificates with the platform certificate store.
    Merge(Vec<CertificateInput>),
    /// Trusts only the specified root certificates, ignoring platform roots.
    Only(Vec<CertificateInput>),
}

impl TlsConfig {
    /// Creates a [`TlsConfig::Merge`] from a single PEM certificate or bundle.
    #[must_use]
    pub fn merge_pem(pem: impl Into<Vec<u8>>) -> Self {
        Self::Merge(vec![CertificateInput::pem(pem)])
    }

    /// Creates a [`TlsConfig::Merge`] from a single DER certificate.
    #[must_use]
    pub fn merge_der(der: impl Into<Vec<u8>>) -> Self {
        Self::Merge(vec![CertificateInput::der(der)])
    }

    /// Creates a [`TlsConfig::Only`] from a single PEM certificate or bundle.
    #[must_use]
    pub fn only_pem(pem: impl Into<Vec<u8>>) -> Self {
        Self::Only(vec![CertificateInput::pem(pem)])
    }

    /// Creates a [`TlsConfig::Only`] from a single DER certificate.
    #[must_use]
    pub fn only_der(der: impl Into<Vec<u8>>) -> Self {
        Self::Only(vec![CertificateInput::der(der)])
    }
}

fn parse_certificates(inputs: &[CertificateInput]) -> Result<Vec<Certificate>, String> {
    let mut certs = Vec::with_capacity(inputs.len());
    for input in inputs {
        match input {
            CertificateInput::Pem(pem) => {
                let parsed = Certificate::from_pem_bundle(pem)
                    .map_err(|err| format!("invalid PEM certificate bundle: {err}"))?;
                if parsed.is_empty() {
                    return Err("invalid PEM certificate bundle: no certificates found".to_owned());
                }
                certs.extend(parsed);
            }
            CertificateInput::Der(der) => {
                if der.is_empty() {
                    return Err("invalid DER certificate: empty input".to_owned());
                }
                let parsed = Certificate::from_der(der)
                    .map_err(|err| format!("invalid DER certificate: {err}"))?;
                certs.push(parsed);
            }
        }
    }
    Ok(certs)
}

fn apply_proxy_config(
    mut builder: reqwest::ClientBuilder,
    proxy_config: &ProxyConfig,
) -> Result<reqwest::ClientBuilder, String> {
    match proxy_config {
        ProxyConfig::SystemEnv => Ok(builder),
        ProxyConfig::Disabled => Ok(builder.no_proxy()),
        ProxyConfig::Explicit {
            http,
            https,
            no_proxy,
        } => {
            builder = builder.no_proxy();
            let parsed_no_proxy = no_proxy
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(NoProxy::from_string);

            if let Some(http_url) = http {
                let mut proxy = Proxy::http(http_url).map_err(|err| {
                    format!(
                        "invalid HTTP proxy URL '{}': {err}",
                        redact_proxy_url(http_url)
                    )
                })?;
                if let Some(ref np) = parsed_no_proxy {
                    proxy = proxy.no_proxy(Some(np.clone()));
                }
                builder = builder.proxy(proxy);
            }

            if let Some(https_url) = https {
                let mut proxy = Proxy::https(https_url).map_err(|err| {
                    format!(
                        "invalid HTTPS proxy URL '{}': {err}",
                        redact_proxy_url(https_url)
                    )
                })?;
                if let Some(ref np) = parsed_no_proxy {
                    proxy = proxy.no_proxy(Some(np.clone()));
                }
                builder = builder.proxy(proxy);
            }

            Ok(builder)
        }
        ProxyConfig::Custom(resolver) => {
            builder = builder.no_proxy();
            let resolver = Arc::clone(resolver);
            let proxy = Proxy::custom(move |url| resolver(url.as_str()));
            Ok(builder.proxy(proxy))
        }
    }
}

fn apply_tls_config(
    builder: reqwest::ClientBuilder,
    tls_config: &TlsConfig,
) -> Result<reqwest::ClientBuilder, String> {
    match tls_config {
        TlsConfig::PlatformDefault => Ok(builder),
        TlsConfig::Merge(inputs) => {
            let certs = parse_certificates(inputs)?;
            Ok(builder.tls_certs_merge(certs))
        }
        TlsConfig::Only(inputs) => {
            let certs = parse_certificates(inputs)?;
            Ok(builder.tls_certs_only(certs))
        }
    }
}

pub(crate) fn build_http_client(
    connect_timeout: Option<Duration>,
    read_timeout: Option<Duration>,
    proxy_config: &ProxyConfig,
    tls_config: &TlsConfig,
) -> Result<Arc<Client>, String> {
    // Manual redirects are required so FileCache enforces HTTP/HTTPS downgrade rules and
    // per-redirect credential stripping in `send_with_redirects_and_auth`.
    let mut builder = Client::builder().redirect(reqwest::redirect::Policy::none());
    if let Some(ct) = connect_timeout {
        builder = builder.connect_timeout(ct);
    }
    if let Some(rt) = read_timeout {
        builder = builder.read_timeout(rt);
    }
    builder = apply_proxy_config(builder, proxy_config)?;
    builder = apply_tls_config(builder, tls_config)?;
    builder
        .build()
        .map(Arc::new)
        .map_err(|err| format!("failed to build HTTP client: {err}"))
}
