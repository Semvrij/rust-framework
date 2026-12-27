use std::time::Duration;

use axum::body::{Body, HttpBody as _};
use axum::response::Response;
use http::{HeaderValue, header};
use http_body_util::BodyExt as _;
use tokio::net::TcpStream;
use vite::Vite;

use crate::Error;
use crate::config::Config;
use crate::view::reload;

const CONNECT_TIMEOUT: Duration = Duration::from_millis(250);

const MANIFEST_NOT_FOUND: &str = "<!-- Vite manifest not found -->";

const SCRIPT_END: &str = "</script>";

#[derive(Clone, Debug)]
pub(super) struct Assets(Vite);

impl Assets {
    pub(super) fn new(config: &Config) -> Self {
        Self(Vite::with_public_dir(config.app.public_path("")).watch(config.app.debug))
    }

    pub(super) fn are_hot(&self) -> bool {
        self.0.is_running_hot()
    }

    pub(super) fn are_built(&self) -> bool {
        !self.are_hot() && self.0.manifest_path().exists()
    }

    pub(super) async fn apply(&self, response: Response) -> (Response, Option<Error>) {
        let headers = response.headers();
        let is_html = headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|content_type| content_type.as_bytes().starts_with(b"text/html"));
        // A page of unknown length may be a stream that never ends...
        let is_whole = response.body().size_hint().exact().is_some();
        if !is_html || !is_whole || headers.contains_key(header::CONTENT_ENCODING) {
            return (response, None);
        }

        let (mut parts, body) = response.into_parts();
        let body = match body.collect().await {
            Ok(body) => body.to_bytes(),
            Err(error) => {
                let failed = futures_util::stream::iter([Err::<Vec<u8>, _>(error)]);

                return (Response::from_parts(parts, Body::from_stream(failed)), None);
            }
        };
        let Ok(page) = std::str::from_utf8(&body) else {
            return (Response::from_parts(parts, Body::from(body)), None);
        };

        let changed = self.page(page).await;
        if changed != page && parts.headers.contains_key(header::CONTENT_LENGTH) {
            parts
                .headers
                .insert(header::CONTENT_LENGTH, HeaderValue::from(changed.len()));
        }

        let manifest = self.0.manifest_path();
        let missing = (changed.contains(MANIFEST_NOT_FOUND) && !manifest.exists()).then(|| {
            Error::msg(format!(
                "the Vite manifest `{}` is missing: run `npm run build`",
                manifest.display()
            ))
        });

        (Response::from_parts(parts, Body::from(changed)), missing)
    }

    async fn page(&self, page: &str) -> String {
        let page = without_script(page.to_owned(), &format!("new EventSource(\"{}\")", reload::PATH));

        match self.0.hot_url() {
            Some(url) if page.contains(&format!("{url}/@")) && !answers(&url).await => {
                let page = without_script(page, &format!("'{url}/@react-refresh'"));

                self.with_built_tags(&page, &url)
            }
            _ => page,
        }
    }

    fn with_built_tags(&self, page: &str, url: &str) -> String {
        const CLIENT: &str = "@vite/client";

        let client = format!(r#"<script type="module" src="{url}/{CLIENT}""#);
        let script = format!("\n<script type=\"module\" src=\"{url}/");
        let stylesheet = format!("\n<link rel=\"stylesheet\" href=\"{url}/");

        let mut built = String::with_capacity(page.len());
        let mut rest = page;
        while let Some((before, group)) = rest.split_once(&client) {
            let Some((attributes, mut after)) = group.split_once("></script>") else {
                break;
            };

            let mut entries = Vec::new();
            while let Some((entry, next)) = [(&script, "></script>"), (&stylesheet, ">")]
                .into_iter()
                .find_map(|(start, end)| {
                    let (entry, tag) = after.strip_prefix(start.as_str())?.split_once('"')?;

                    Some((entry, tag.split_once(end)?.1))
                })
                .filter(|(entry, _)| *entry != CLIENT)
            {
                entries.push(unescape(entry));
                after = next;
            }

            let nonce = attributes
                .strip_prefix(" nonce=\"")
                .and_then(|nonce| nonce.strip_suffix('"'))
                .unwrap_or_default();
            let vite = self.0.clone().hot_file("").csp_nonce(unescape(nonce));
            built.push_str(before);
            built.push_str(&vite.tags(entries));
            rest = after;
        }
        built.push_str(rest);

        built
    }
}

async fn answers(url: &str) -> bool {
    let addresses = ::url::Url::parse(url)
        .ok()
        .and_then(|url| url.socket_addrs(|| None).ok())
        .unwrap_or_default();

    for address in addresses {
        if let Ok(Ok(_)) = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await {
            return true;
        }
    }

    false
}

fn without_script(mut page: String, source: &str) -> String {
    while let Some(index) = page.find(source) {
        let (Some(start), Some(end)) = (page[..index].rfind("<script"), page[index..].find(SCRIPT_END)) else {
            break;
        };
        page.replace_range(start..index + end + SCRIPT_END.len(), "");
    }

    page
}

fn unescape(attribute: &str) -> String {
    attribute
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}
