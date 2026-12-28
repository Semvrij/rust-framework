//! Client ID metadata documents: apps whose `client_id` is the URL of a JSON document about them.
//!
//! Anyone can name a URL, so the server fetches one only from a public address, without following
//! redirects, and reads only a few kilobytes of it.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::StreamExt as _;
use http::header;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::{Host, Url};

use super::client::{self, Client, MAX_ID, Registration};
use super::endpoints::described;
use super::fake::Fakes;
use crate::context::{Context, Internals as _};
use crate::error::Result;
use crate::http::client::{Client as Http, reqwest};

const MAX_BYTES: usize = 5 * 1024;
const TIMEOUT: Duration = Duration::from_secs(3);

/// How long the cache keeps a document that doesn't say, and at least and at most when it does.
const DEFAULT_TTL: u64 = 5 * 60;
const MIN_TTL: u64 = 60;
const MAX_TTL: u64 = 24 * 60 * 60;

static HTTP: LazyLock<Http> = LazyLock::new(|| {
    Http::for_provider().configure_transport(|transport| {
        // A proxy would resolve the host itself, after the address check...
        transport
            .no_proxy()
            .https_only(true)
            .dns_resolver(Arc::new(PublicAddresses))
    })
});

/// The client that the document at `id` describes, or why there isn't one.
pub(super) async fn client(id: &str) -> Result<std::result::Result<Client, String>> {
    if let Err(problem) = check_url(id) {
        return Ok(Err(problem));
    }
    if let Some(document) = Context::current().and_then(|context| context.part::<Fakes>().document(id)) {
        return parse(id, document);
    }

    let key = format!("laravel:oauth:document:{}", client::hash(id));
    let fetched = match crate::cache::get::<Fetched>(&key).await? {
        Some(fetched) => fetched,
        None => {
            let (fetched, ttl) = match fetch(id).await {
                Ok((document, ttl)) => (Fetched::Document(document), ttl),
                // Keep a failure too, so that a bad URL can't make this server call another site over and over...
                Err(problem) => (Fetched::Failed(problem), MIN_TTL),
            };
            crate::cache::put(&key, &fetched, Duration::from_secs(ttl)).await?;
            fetched
        }
    };

    match fetched {
        Fetched::Document(document) => parse(id, document),
        Fetched::Failed(problem) => Ok(Err(problem)),
    }
}

#[derive(Serialize, Deserialize)]
enum Fetched {
    Document(Value),
    Failed(String),
}

fn check_url(id: &str) -> std::result::Result<(), String> {
    let invalid = |problem: &str| Err(format!("The `client_id` URL {problem}."));
    if id.len() > MAX_ID {
        return invalid("is too long");
    }
    let Ok(url) = Url::parse(id) else {
        return invalid("isn't valid");
    };
    if url.as_str() != id {
        return invalid("isn't in its normal form");
    }
    if url.scheme() != "https" || url.port().is_some() {
        return invalid("must use https on its default port");
    }
    if !matches!(url.host(), Some(Host::Domain(_))) {
        return invalid("must name a host, not an address");
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return invalid("can't have credentials or a fragment");
    }
    if url.path() == "/" {
        return invalid("needs a path");
    }

    Ok(())
}

async fn fetch(id: &str) -> std::result::Result<(Value, u64), String> {
    let unreachable = || "The client's metadata document couldn't be fetched.".to_owned();
    let read = async {
        let response = HTTP
            .get(id)
            .accept_json()
            .timeout(TIMEOUT)
            .stream()
            .await
            .map_err(|error| {
                crate::foundation::telemetry::logging(
                    &error,
                    || tracing::info!(client = id, %error, "An OAuth client's metadata document couldn't be fetched"),
                );
                unreachable()
            })?;
        if response.status() != http::StatusCode::OK {
            return Err(format!(
                "The client's metadata document responded with HTTP {}.",
                response.status().as_u16()
            ));
        }
        let is_json = response
            .header(header::CONTENT_TYPE.as_str())
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| {
                let value = value.trim().to_ascii_lowercase();
                value == "application/json" || (value.starts_with("application/") && value.ends_with("+json"))
            });
        if !is_json {
            return Err("The client's metadata document isn't JSON.".to_owned());
        }
        let ttl = ttl(response.header(header::CACHE_CONTROL.as_str()));

        let mut body = Vec::new();
        let mut chunks = response.chunks();
        while let Some(chunk) = chunks.next().await {
            body.extend_from_slice(&chunk.map_err(|_| unreachable())?);
            if body.len() > MAX_BYTES {
                return Err("The client's metadata document is larger than 5 KB.".to_owned());
            }
        }
        let document =
            serde_json::from_slice(&body).map_err(|_| "The client's metadata document isn't valid JSON.".to_owned())?;

        Ok((document, ttl))
    };

    // A stream's timeout limits each chunk, so limit the whole response too...
    tokio::time::timeout(TIMEOUT, read)
        .await
        .unwrap_or_else(|_| Err(unreachable()))
}

fn ttl(cache_control: Option<&str>) -> u64 {
    let mut ttl = DEFAULT_TTL;
    for directive in cache_control.unwrap_or_default().split(',') {
        let directive = directive.trim().to_ascii_lowercase();
        if matches!(directive.as_str(), "no-store" | "no-cache") {
            return MIN_TTL;
        }
        if let Some(seconds) = directive.strip_prefix("max-age=").and_then(|value| value.parse().ok()) {
            ttl = seconds;
        }
    }

    ttl.clamp(MIN_TTL, MAX_TTL)
}

/// The fields of a document that decide how the client works.
#[derive(Deserialize)]
struct Document {
    client_id: String,
    client_name: Option<String>,
    redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
}

fn parse(id: &str, document: Value) -> Result<std::result::Result<Client, String>> {
    let invalid = |problem: &str| Ok(Err(format!("The client's metadata document {problem}.")));
    let metadata: Map<String, Value> = match document {
        Value::Object(metadata) => metadata,
        _ => return invalid("isn't a JSON object"),
    };
    let Ok(document) = serde_json::from_value::<Document>(Value::Object(metadata.clone())) else {
        return invalid("needs a `client_id` and `redirect_uris`");
    };
    if document.client_id != id {
        return invalid("has another `client_id` than its URL");
    }
    if document
        .token_endpoint_auth_method
        .is_some_and(|method| method != "none")
    {
        return invalid("asks for client authentication, which this server doesn't support for documents");
    }
    if document.redirect_uris.is_empty() {
        return invalid("has no `redirect_uris`");
    }
    if let Some(problem) = document
        .redirect_uris
        .iter()
        .find_map(|uri| client::redirect_problem(uri))
    {
        return invalid(&format!(
            "has an invalid redirect URI: {}",
            problem.trim_end_matches('.')
        ));
    }
    let name = document
        .client_name
        .and_then(|name| client::shown_name(&name))
        .unwrap_or_else(|| id.to_owned());

    Ok(Ok(Client {
        id: id.to_owned(),
        name: name.chars().take(MAX_ID).collect(),
        registration: Registration::MetadataDocument,
        redirect_uris: document.redirect_uris,
        metadata: described(metadata),
        revoked_at: None,
        created_at: super::stored_now()?,
        secret: None,
    }))
}

/// Resolves a host to its public addresses only. The transport connects to the addresses that this
/// returns, so a host can't pass the check and then resolve to another address.
struct PublicAddresses;

impl reqwest::dns::Resolve for PublicAddresses {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let addresses: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|address| is_public(address.ip()))
                .collect();
            if addresses.is_empty() {
                return Err(format!("`{}` has no public address", name.as_str()).into());
            }

            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Whether anyone on the internet could reach `ip`, by the registries of RFC 6890.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();

    !matches!(
        (a, b, c),
        (0 | 10 | 127 | 224.., _, _)
            | (100, 64..=127, _)
            | (169, 254, _)
            | (172, 16..=31, _)
            | (192, 0, 0 | 2)
            | (192, 88, 99)
            | (192, 168, _)
            | (198, 18 | 19, _)
            | (198, 51, 100)
            | (203, 0, 113)
    )
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    // A network that has only IPv6 reaches IPv4 addresses through these prefixes...
    if let Some(ip) = ip.to_ipv4_mapped() {
        return is_public_v4(ip);
    }
    let [a, b, c, d, e, f, g, h] = ip.segments();
    if [a, b, c, d, e, f] == [0x64, 0xff9b, 0, 0, 0, 0] {
        let ([g1, g2], [h1, h2]) = (g.to_be_bytes(), h.to_be_bytes());
        return is_public_v4(Ipv4Addr::new(g1, g2, h1, h2));
    }

    // Only 2000::/3 is assigned to the internet. It holds special ranges, such as 6to4 and examples...
    (0x2000..0x4000).contains(&a)
        && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
        && a != 0x2002
        && !(a == 0x3fff && b < 0x1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_are_fetched_only_from_public_addresses() {
        for private in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "64:ff9b::a9fe:a9fe",
            "fc00::1",
            "fd00:ec2::254",
            "fe80::1",
            "2001::1",
            "2001:db8::1",
            "2002:7f00:1::",
        ] {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        for public in [
            "1.1.1.1",
            "100.63.255.255",
            "172.15.0.1",
            "172.32.0.1",
            "198.20.0.1",
            "::ffff:1.1.1.1",
            "64:ff9b::101:101",
            "2606:4700::1111",
            "2001:4860:4860::8888",
        ] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
    }

    #[test]
    fn client_id_urls_name_a_document_on_a_public_host() {
        assert!(check_url("https://claude.ai/oauth/mcp-client.json").is_ok());
        for invalid in [
            "https://claude.ai",
            "https://claude.ai/",
            "https://claude.ai:8443/client.json",
            "https://169.254.169.254/client.json",
            "https://[::1]/client.json",
            "https://user@claude.ai/client.json",
            "https://claude.ai/client.json#top",
            "https://claude.ai/a/../client.json",
            "https://CLAUDE.ai/client.json",
        ] {
            assert!(check_url(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn documents_stay_cached_for_a_minute_to_a_day() {
        assert_eq!(ttl(None), DEFAULT_TTL);
        assert_eq!(ttl(Some("public, max-age=600")), 600);
        assert_eq!(ttl(Some("max-age=0")), MIN_TTL);
        assert_eq!(ttl(Some("max-age=600, no-store")), MIN_TTL);
        assert_eq!(ttl(Some("max-age=31536000")), MAX_TTL);
    }
}
