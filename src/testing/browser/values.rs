use std::ffi::OsStr;
use std::fmt::Debug;
use std::path::{Path, PathBuf};

/// A checkbox or radio button for a browser step.
///
/// Pass a string, or a pair to find one field of a group by its value:
///
/// ```no_run
/// # use laravel::testing::prelude::*;
/// # async fn test(page: laravel::testing::Page) {
/// page.check("terms").check(("roles[]", "admin")).await;
/// # }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` isn't a field or a field and its value",
    label = "expected a field, or a pair of a field and its value",
    note = "pass a field such as `\"terms\"`, or a pair such as `(\"roles[]\", \"admin\")`"
)]
pub trait IntoField: Debug {
    /// Convert into a field, and its value when it has one.
    fn into_field(self) -> (String, Option<String>);
}

impl<T: AsRef<str> + Debug + ?Sized> IntoField for &T {
    fn into_field(self) -> (String, Option<String>) {
        (self.as_ref().to_owned(), None)
    }
}

impl<T: AsRef<str> + Debug, V: AsRef<str> + Debug> IntoField for (T, V) {
    fn into_field(self) -> (String, Option<String>) {
        (self.0.as_ref().to_owned(), Some(self.1.as_ref().to_owned()))
    }
}

/// One or several values for a browser step.
///
/// [`select`](super::InteractsWithBrowser::select), [`attach`](super::InteractsWithBrowser::attach),
/// and [`keys`](super::InteractsWithBrowser::keys) accept a string or a path. To pass several
/// values, use an array, a slice, or a `Vec`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` isn't a value or a list of values",
    label = "expected a value or a list of them",
    note = "pass a value such as `\"Enter\"`, or a list such as `[\"ArrowDown\", \"Enter\"]`"
)]
pub trait IntoValues {
    /// Convert into a list of values, in order.
    fn into_values(self) -> Vec<String>;
}

fn value(value: impl AsRef<OsStr>) -> String {
    value.as_ref().to_string_lossy().into_owned()
}

macro_rules! one_value {
    ($($type:ty),*) => {
        $(
            impl IntoValues for $type {
                fn into_values(self) -> Vec<String> {
                    vec![value(self)]
                }
            }
        )*
    };
}

one_value!(&str, String, &String, &Path, PathBuf, &PathBuf);

impl<T: AsRef<OsStr>, const N: usize> IntoValues for [T; N] {
    fn into_values(self) -> Vec<String> {
        self.as_slice().into_values()
    }
}

impl<T: AsRef<OsStr>> IntoValues for Vec<T> {
    fn into_values(self) -> Vec<String> {
        self.as_slice().into_values()
    }
}

impl<T: AsRef<OsStr>> IntoValues for &[T] {
    fn into_values(self) -> Vec<String> {
        self.iter().map(value).collect()
    }
}

impl<T: AsRef<OsStr>, const N: usize> IntoValues for &[T; N] {
    fn into_values(self) -> Vec<String> {
        self.as_slice().into_values()
    }
}

impl<T: AsRef<OsStr>> IntoValues for &Vec<T> {
    fn into_values(self) -> Vec<String> {
        self.as_slice().into_values()
    }
}
