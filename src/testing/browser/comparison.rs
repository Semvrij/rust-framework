use std::borrow::Cow;

use ::url::Url;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use serde_json::Value;

use super::chrome::Failure;
use crate::str::Str as _;

const FRAGMENT: &AsciiSet = &CONTROLS.add(b' ').add(b'"').add(b'<').add(b'>').add(b'`');
const PATH: &AsciiSet = &FRAGMENT.add(b'#').add(b'?').add(b'^').add(b'{').add(b'}');

#[derive(Clone, Copy, Debug)]
pub(super) enum Part {
    Title,
    Url,
    Scheme,
    Host,
    Port,
    Path,
    Fragment,
}

impl Part {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Title => "page title",
            Self::Url => "URL",
            Self::Scheme => "scheme",
            Self::Host => "host",
            Self::Port => "port",
            Self::Path => "path",
            Self::Fragment => "fragment",
        }
    }

    pub(super) const fn operation(self) -> &'static str {
        match self {
            Self::Title => "title",
            _ => "url",
        }
    }

    pub(super) fn of(self, read: &Value) -> Result<String, Failure> {
        Ok(match self {
            Self::Title => read.as_str().unwrap_or_default().to_owned(),
            Self::Url => {
                let url = parse_url(read)?;
                let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
                let host = url.host_str().unwrap_or_default();

                format!("{}://{host}{port}{}", url.scheme(), url.path())
            }
            Self::Scheme => parse_url(read)?.scheme().to_owned(),
            Self::Host => parse_url(read)?.host_str().unwrap_or_default().to_owned(),
            Self::Port => parse_url(read)?.port_or_known_default().unwrap_or(80).to_string(),
            Self::Path => parse_url(read)?.path().to_owned(),
            Self::Fragment => parse_url(read)?.fragment().unwrap_or_default().to_owned(),
        })
    }

    fn encode(self, text: &str) -> Cow<'_, str> {
        match self {
            Self::Url | Self::Path => utf8_percent_encode(text, PATH).into(),
            Self::Fragment => utf8_percent_encode(text, FRAGMENT).into(),
            _ => text.into(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Comparison {
    Is,
    IsNot,
    Resembles,
    ResemblesUrl,
    BeginsWith,
    EndsWith,
    Contains,
}

impl Comparison {
    pub(super) fn check(self, part: Part, actual: &str, expected: &str) -> Result<(), Failure> {
        let encoded = &*part.encode(expected);
        let (passes, wanted) = match self {
            Self::Is => (actual == encoded, "to be"),
            Self::IsNot => (actual != encoded, "not to be"),
            Self::Resembles => (actual.resembles(encoded), "to be"),
            Self::ResemblesUrl => (
                actual.resembles(encoded) || actual.trim_end_matches('/').resembles(encoded),
                "to be",
            ),
            Self::BeginsWith => (actual.starts_with(encoded), "to begin with"),
            Self::EndsWith => (actual.ends_with(encoded), "to end with"),
            Self::Contains => (actual.contains(encoded), "to contain"),
        };
        if passes {
            return Ok(());
        }

        let found = match self {
            Self::IsNot => "it is".to_owned(),
            _ => format!("it's `{actual}`"),
        };

        Err(format!(
            "expected the {} {wanted} `{expected}`, but {found}",
            part.name()
        ))
    }
}

/// Whether two JSON values are equal in JavaScript, where `2` and `2.0` are the same number.
pub(super) fn same_value(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Number(actual), Value::Number(expected)) if actual.is_f64() != expected.is_f64() => {
            actual.as_f64() == expected.as_f64()
        }
        (Value::Array(actual), Value::Array(expected)) => {
            actual.len() == expected.len()
                && actual
                    .iter()
                    .zip(expected)
                    .all(|(actual, expected)| same_value(actual, expected))
        }
        (Value::Object(actual), Value::Object(expected)) => {
            actual.len() == expected.len()
                && actual
                    .iter()
                    .all(|(key, actual)| expected.get(key).is_some_and(|expected| same_value(actual, expected)))
        }
        _ => actual == expected,
    }
}

pub(super) fn parse_url(url: &Value) -> Result<Url, Failure> {
    let url = url.as_str().unwrap_or_default();

    Url::parse(url).map_err(|error| format!("the page's URL `{url}` isn't valid: {error}"))
}

pub(super) fn query_string_has(url: &Url, name: &str, expected: Option<&str>) -> Result<(), Failure> {
    let values: Vec<_> = url
        .query_pairs()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value)
        .collect();
    if values.is_empty() {
        return Err(format!(
            "expected the query string to have `{name}`, but the URL is `{url}`"
        ));
    }

    match expected {
        Some(expected) if !values.iter().any(|value| value == expected) => Err(format!(
            "expected the query string's `{name}` to be `{expected}`, but it's `{}`",
            values.join("`, `")
        )),
        _ => Ok(()),
    }
}

pub(super) fn query_string_missing(url: &Url, name: &str) -> Result<(), Failure> {
    if url.query_pairs().any(|(key, _)| key == name) {
        return Err(format!(
            "expected the query string not to have `{name}`, but the URL is `{url}`"
        ));
    }

    Ok(())
}
