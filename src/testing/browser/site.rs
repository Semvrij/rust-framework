use ::url::{Host, Url};

use crate::foundation::Application;

#[derive(Clone, Debug)]
pub(super) struct Site {
    pub(super) url: Url,
    app_host: String,
    hosts: Vec<String>,
}

impl Site {
    pub(super) fn new(application: &Application, host: Option<&Host>) -> Self {
        let app_url = &application.config().app.url;
        let mut url = Url::parse(app_url).and_then(|url| url.join("/")).unwrap_or_else(|_| {
            panic!("`APP_URL` must be a full URL, such as `http://localhost`, but it's `{app_url}`")
        });

        let app_host = url.host_str().unwrap_or_default().to_owned();
        let mut hosts: Vec<String> = application
            .routes()
            .iter()
            .filter_map(|route| route.domain.clone())
            .collect();
        if let Some(host) = host {
            let host = host.to_string();
            url.set_host(Some(&host)).expect("a parsed host is valid");
            hosts.push(host);
        }

        Self { url, app_host, hosts }
    }

    pub(super) fn answers(&self, host: &str, port: u16) -> bool {
        (matches!(port, 80 | 443) || self.url.port_or_known_default() == Some(port))
            && (is_within(host, without_brackets(&self.app_host))
                || self
                    .hosts
                    .iter()
                    .any(|pattern| matches(without_brackets(pattern), host)))
    }

    pub(super) fn resolve(&self, url: &str) -> String {
        self.with_scheme(url)
            .or_else(|| self.url.join(url).ok())
            .map_or_else(|| url.to_owned(), String::from)
    }

    fn with_scheme(&self, input: &str) -> Option<Url> {
        if input.starts_with('/') {
            return None;
        }

        let mut url = Url::parse(&format!("{}://{input}", self.url.scheme())).ok()?;
        if !self.answers(without_brackets(url.host_str()?), url.port_or_known_default()?) {
            return None;
        }

        let authority = input.split(['/', '\\', '?', '#']).next()?;
        let has_port = authority
            .rsplit_once(':')
            .is_some_and(|(_, port)| port.parse::<u16>().is_ok());
        if url.port().is_none() && !has_port {
            url.set_port(self.url.port()).ok()?;
        }

        Some(url)
    }
}

pub(super) fn is_within(host: &str, parent: &str) -> bool {
    host.strip_suffix(parent)
        .is_some_and(|subdomain| subdomain.is_empty() || subdomain.ends_with('.'))
}

pub(super) fn without_brackets(host: &str) -> &str {
    host.trim_matches(['[', ']'])
}

fn matches(pattern: &str, host: &str) -> bool {
    pattern.split('.').count() == host.split('.').count()
        && pattern
            .split('.')
            .zip(host.split('.'))
            .all(|(pattern, label)| pattern.starts_with('{') || pattern.eq_ignore_ascii_case(label))
}
