//! The animated display of bars and spinners on stderr: cliclack's with the `prompts` feature. Without it, nothing
//! animates (`Console::animates_progress`), so no display is ever made, and progress writes plain start and finish
//! lines.

#[cfg(feature = "prompts")]
pub(super) use cliclack::{MultiProgress, ProgressBar};

/// A bar that counts up to `length`, or a spinner without one, started with `message`.
#[cfg(feature = "prompts")]
#[expect(
    clippy::unnecessary_wraps,
    reason = "without the `prompts` feature there is no display"
)]
pub(super) fn start(length: Option<u64>, message: &str) -> Option<ProgressBar> {
    let bar = length.map_or_else(cliclack::spinner, cliclack::progress_bar);
    bar.start(message);
    Some(bar)
}

/// A bar or spinner as `start` makes it, in `group`.
#[cfg(feature = "prompts")]
#[expect(
    clippy::unnecessary_wraps,
    reason = "without the `prompts` feature there is no display"
)]
pub(super) fn start_in(group: &MultiProgress, length: Option<u64>, message: &str) -> Option<ProgressBar> {
    let bar = group.add(length.map_or_else(cliclack::spinner, cliclack::progress_bar));
    bar.start(message);
    Some(bar)
}

/// A group of bars and spinners under `message`.
#[cfg(feature = "prompts")]
#[expect(
    clippy::unnecessary_wraps,
    reason = "without the `prompts` feature there is no display"
)]
pub(super) fn group(message: &str) -> Option<MultiProgress> {
    Some(cliclack::multi_progress(message))
}

/// No bar is ever made without the `prompts` feature.
#[cfg(not(feature = "prompts"))]
pub(super) enum ProgressBar {}

#[cfg(not(feature = "prompts"))]
impl ProgressBar {
    pub(super) fn set_position(&self, _position: u64) {
        match *self {}
    }

    pub(super) fn stop(&self, _message: &str) {
        match *self {}
    }

    pub(super) fn cancel(&self, _message: &str) {
        match *self {}
    }

    pub(super) fn error(&self, _message: &str) {
        match *self {}
    }
}

/// No group is ever made without the `prompts` feature.
#[cfg(not(feature = "prompts"))]
pub(super) enum MultiProgress {}

#[cfg(not(feature = "prompts"))]
impl MultiProgress {
    pub(super) fn stop(&self) {
        match *self {}
    }

    pub(super) fn cancel(&self) {
        match *self {}
    }
}

/// No bar without the `prompts` feature.
#[cfg(not(feature = "prompts"))]
pub(super) fn start(_length: Option<u64>, _message: &str) -> Option<ProgressBar> {
    None
}

/// No group, so no bar in one, without the `prompts` feature.
#[cfg(not(feature = "prompts"))]
pub(super) fn start_in(group: &MultiProgress, _length: Option<u64>, _message: &str) -> Option<ProgressBar> {
    match *group {}
}

/// No group without the `prompts` feature.
#[cfg(not(feature = "prompts"))]
pub(super) fn group(_message: &str) -> Option<MultiProgress> {
    None
}
