/// The error returned when a configuration value isn't one of the known options, such as a
/// log format, a `SameSite` value, or an empty driver name.
///
/// ```
/// use laravel::config::{UnknownValue, logging::LogFormat};
///
/// let error: UnknownValue = "yaml".parse::<LogFormat>().unwrap_err();
///
/// assert_eq!(error.to_string(), "`yaml` isn't one of: text, json");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{value}` isn't one of: {expected}")]
pub struct UnknownValue {
    value: String,
    expected: &'static str,
}

impl UnknownValue {
    pub(crate) fn new(value: &str, expected: &'static str) -> Self {
        Self {
            value: value.to_owned(),
            expected,
        }
    }
}

/// An [`UnknownValue`] for the configuration sections of the framework's other crates.
#[must_use]
pub fn unknown_value(value: &str, expected: &'static str) -> UnknownValue {
    UnknownValue::new(value, expected)
}
