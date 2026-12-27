use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::ops::Range;
use std::sync::Arc;
use std::time::SystemTime;

use futures_util::TryStreamExt;
use futures_util::future::BoxFuture;

use super::{ByteStream, EntryStream, Metadata, ReadFile, SignedRequest, StorageManager};
use crate::config::DriverSettings;
use crate::config::filesystems::{CustomDisk, DiskConfig};
use crate::container::{Bindings, Container, LazyDriver};
use crate::{Error, Result};

/// Which entries a [`Driver::list`] call returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// Files, excluding directories.
    Files,
    /// Directories, excluding files.
    Directories,
}

/// A single HTTP byte range requested by a [`FileResponse`](super::FileResponse), such as
/// `bytes=0-99`, `bytes=100-`, or `bytes=-50`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    /// Bytes from `start` through `end`, inclusive.
    FromTo {
        /// The zero-based offset of the first byte.
        start: u64,
        /// The zero-based offset of the last byte, inclusive.
        end: u64,
    },
    /// Bytes from `start` through the end of the file.
    From(u64),
    /// The last `length` bytes of the file.
    Suffix(u64),
}

pub(super) enum ParsedRange {
    None,
    Invalid,
    Range(ByteRange),
}

impl ByteRange {
    /// Resolves this range against a file of `size` bytes, returning a half-open `start..end` byte
    /// range, or `None` when the file can't satisfy the range.
    ///
    /// ```
    /// use laravel::storage::ByteRange;
    ///
    /// assert_eq!(ByteRange::FromTo { start: 0, end: 9 }.resolve(100), Some(0..10));
    /// assert_eq!(ByteRange::From(90).resolve(100), Some(90..100));
    /// assert_eq!(ByteRange::Suffix(10).resolve(100), Some(90..100));
    /// assert_eq!(ByteRange::From(100).resolve(100), None);
    /// ```
    #[must_use]
    pub fn resolve(self, size: u64) -> Option<Range<u64>> {
        if size == 0 {
            return None;
        }
        match self {
            Self::FromTo { start, end } => {
                if start >= size || start > end {
                    return None;
                }
                Some(start..end.min(size - 1) + 1)
            }
            Self::From(start) => (start < size).then_some(start..size),
            Self::Suffix(length) => {
                if length == 0 {
                    return None;
                }
                let length = length.min(size);
                Some(size - length..size)
            }
        }
    }

    pub(super) fn parse(header: Option<&str>) -> ParsedRange {
        let Some(value) = header.and_then(|value| value.strip_prefix("bytes=")) else {
            return ParsedRange::None;
        };
        if value.contains(',') {
            return ParsedRange::None;
        }
        let Some((start, end)) = value.split_once('-') else {
            return ParsedRange::None;
        };
        if start.is_empty() {
            let Ok(length) = end.parse::<u64>() else {
                return ParsedRange::Invalid;
            };
            if length == 0 {
                return ParsedRange::Invalid;
            }
            return ParsedRange::Range(Self::Suffix(length));
        }
        let Ok(start) = start.parse::<u64>() else {
            return ParsedRange::Invalid;
        };
        if end.is_empty() {
            return ParsedRange::Range(Self::From(start));
        }
        let Ok(end) = end.parse::<u64>() else {
            return ParsedRange::Invalid;
        };
        if start > end {
            return ParsedRange::Invalid;
        }
        ParsedRange::Range(Self::FromTo { start, end })
    }
}

/// Response header overrides requested for a [`Driver::temporary_url`], such as those set on a
/// [`FileResponse`](super::FileResponse).
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct TemporaryUrlOptions<'a> {
    /// The `Content-Disposition` header the signed download should send, if set.
    pub content_disposition: Option<&'a str>,
    /// The `Content-Type` header the signed download should send, if set.
    pub content_type: Option<&'a str>,
}

/// A storage backend that keeps files on a named [`Disk`](super::Disk).
///
/// The framework provides local, S3, Laravel Cloud, and read-through disks. To add another
/// backend, such as Google Cloud Storage, Azure Blob Storage, SFTP, or OpenDAL, implement this
/// trait and register a named factory with [`Drivers::extend`]:
///
/// ```
/// use laravel::storage::{ByteStream, Driver, EntryKind, EntryStream, Metadata, NotFound, ReadFile};
///
/// struct MyDriver;
///
/// impl Driver for MyDriver {
///     async fn read(&self, path: &str) -> laravel::Result<ReadFile> {
///         Err(NotFound::new(path).into())
///     }
///
///     async fn write(&self, _path: &str, _contents: ByteStream) -> laravel::Result<()> {
///         Ok(())
///     }
///
///     async fn metadata(&self, path: &str) -> laravel::Result<Metadata> {
///         Err(NotFound::new(path).into())
///     }
///
///     async fn delete(&self, _path: &str) -> laravel::Result<()> {
///         Ok(())
///     }
///
///     async fn list(
///         &self,
///         _directory: &str,
///         _kind: EntryKind,
///         _recursive: bool,
///     ) -> laravel::Result<EntryStream> {
///         Ok(Box::pin(laravel::stream::empty()))
///     }
///
///     async fn delete_directory(&self, _path: &str) -> laravel::Result<()> {
///         Ok(())
///     }
/// }
/// ```
///
/// Every path arrives relative to the disk's root and already validated against traversal,
/// backslashes, and control characters. In [`list`](Self::list), an empty `directory` names the
/// disk's root. Report a missing file from [`read`](Self::read), [`read_range`](Self::read_range),
/// and [`metadata`](Self::metadata) with [`NotFound::new`](super::NotFound::new).
///
/// By default, `read_range`, `delete_many`, `make_directory`, `directory_exists`, `copy`,
/// `rename`, `url`, `temporary_url`, `temporary_upload_url`, and `location` fall back to the
/// required methods or report the capability as unsupported. Override them when your backend can
/// handle them natively.
pub trait Driver: Send + Sync + 'static {
    /// Opens a file for streaming.
    ///
    /// # Errors
    ///
    /// Fails with [`NotFound`](super::NotFound) when the file doesn't exist, or when the backend
    /// can't be read.
    fn read(&self, path: &str) -> impl Future<Output = Result<ReadFile>> + Send;

    /// Writes `contents` to `path`, replacing any file there.
    ///
    /// # Errors
    ///
    /// Fails when `contents` yields an error or the backend can't be written.
    fn write(&self, path: &str, contents: ByteStream) -> impl Future<Output = Result<()>> + Send;

    /// Returns a file's size, MIME type, and modification time.
    ///
    /// # Errors
    ///
    /// Fails with [`NotFound`](super::NotFound) when the file doesn't exist, or when the backend
    /// can't be read.
    fn metadata(&self, path: &str) -> impl Future<Output = Result<Metadata>> + Send;

    /// Deletes a file. Deleting a missing file succeeds.
    ///
    /// # Errors
    ///
    /// Fails when the backend can't be written.
    fn delete(&self, path: &str) -> impl Future<Output = Result<()>> + Send;

    /// Lists files or directories under `directory`, relative to the disk's root. An empty
    /// `directory` lists the root, and a missing directory yields an empty stream.
    ///
    /// # Errors
    ///
    /// Fails when the listing can't start. Errors while reading later pages are yielded by the
    /// stream.
    fn list(
        &self,
        directory: &str,
        kind: EntryKind,
        recursive: bool,
    ) -> impl Future<Output = Result<EntryStream>> + Send;

    /// Deletes a directory and everything in it. Deleting a missing directory succeeds.
    ///
    /// # Errors
    ///
    /// Fails when the backend can't be written, or with [`DeleteFailed`](super::DeleteFailed) when
    /// some files couldn't be deleted.
    fn delete_directory(&self, path: &str) -> impl Future<Output = Result<()>> + Send;

    /// Opens a single byte range of a file for a [`FileResponse`](super::FileResponse).
    ///
    /// Return `Ok(None)` (the default) to let Laravel read the whole file with [`read`](Self::read)
    /// and slice the requested bytes. When returning `Ok(Some(file))`, set `file.metadata.size` to
    /// the full file's size and position `file.stream` at the first byte of
    /// [`range.resolve(size)`](ByteRange::resolve). If the range isn't satisfiable, return an empty
    /// stream with the file's metadata so Laravel answers with `416 Range Not Satisfiable`.
    ///
    /// # Errors
    ///
    /// Fails with [`NotFound`](super::NotFound) when the file doesn't exist, or when the backend
    /// can't be read.
    fn read_range(&self, path: &str, range: ByteRange) -> impl Future<Output = Result<Option<ReadFile>>> + Send {
        let _ = (path, range);
        async { Ok(None) }
    }

    /// Deletes several files and returns each path that couldn't be deleted with its error.
    /// Deleting a missing file succeeds. By default, deletes each path in turn with
    /// [`delete`](Self::delete).
    fn delete_many(&self, paths: &[String]) -> impl Future<Output = Vec<(String, Error)>> + Send {
        async move {
            let mut failures = Vec::new();
            for path in paths {
                if let Err(error) = self.delete(path).await {
                    failures.push((path.clone(), error));
                }
            }
            failures
        }
    }

    /// Creates a directory and any missing parent directories. Succeeds when the directory already
    /// exists. By default, does nothing, for object stores without directories.
    ///
    /// # Errors
    ///
    /// Fails when the backend can't be written.
    fn make_directory(&self, path: &str) -> impl Future<Output = Result<()>> + Send {
        let _ = path;
        async { Ok(()) }
    }

    /// Whether a directory exists. By default, checks whether [`list`](Self::list) finds any file
    /// or subdirectory under `path`.
    ///
    /// # Errors
    ///
    /// Fails when the backend can't be read.
    fn directory_exists(&self, path: &str) -> impl Future<Output = Result<bool>> + Send {
        async move {
            let mut files = self.list(path, EntryKind::Files, true).await?;
            if files.try_next().await?.is_some() {
                return Ok(true);
            }
            let mut directories = self.list(path, EntryKind::Directories, false).await?;
            Ok(directories.try_next().await?.is_some())
        }
    }

    /// Copies a file within this disk natively, replacing any file at `destination`. Return
    /// `Ok(true)` when the copy succeeded, or `Ok(false)` (the default) to let Laravel stream the
    /// bytes with [`read`](Self::read) and [`write`](Self::write).
    ///
    /// # Errors
    ///
    /// Fails with [`NotFound`](super::NotFound) when `path` doesn't exist, or when the backend
    /// fails.
    fn copy(&self, path: &str, destination: &str) -> impl Future<Output = Result<bool>> + Send {
        let _ = (path, destination);
        async { Ok(false) }
    }

    /// Moves a file within this disk natively, replacing any file at `destination`. Return
    /// `Ok(true)` when the move succeeded, or `Ok(false)` (the default) to let Laravel fall back
    /// to copying and deleting.
    ///
    /// # Errors
    ///
    /// Fails with [`NotFound`](super::NotFound) when `path` doesn't exist, or when the backend
    /// fails.
    fn rename(&self, path: &str, destination: &str) -> impl Future<Output = Result<bool>> + Send {
        let _ = (path, destination);
        async { Ok(false) }
    }

    /// Returns a public URL for `path`, or `Ok(None)` (the default) when the disk has no public
    /// URL.
    ///
    /// # Errors
    ///
    /// Fails when building the URL fails.
    fn url(&self, path: &str) -> impl Future<Output = Result<Option<String>>> + Send {
        let _ = path;
        async { Ok(None) }
    }

    /// Returns a signed URL that downloads `path` until `expires`, or `Ok(None)` (the default)
    /// when the disk can't sign download URLs.
    ///
    /// # Errors
    ///
    /// Fails when signing the URL fails.
    fn temporary_url(
        &self,
        path: &str,
        expires: SystemTime,
        options: TemporaryUrlOptions<'_>,
    ) -> impl Future<Output = Result<Option<String>>> + Send {
        let _ = (path, expires, options);
        async { Ok(None) }
    }

    /// Returns a signed request that uploads a file to `path` until `expires`, or `Ok(None)` (the
    /// default) when the disk can't sign upload requests. When `content_type` is `Some`, the
    /// signature should require clients to send that `Content-Type` header.
    ///
    /// # Errors
    ///
    /// Fails when signing the request fails.
    fn temporary_upload_url(
        &self,
        path: &str,
        expires: SystemTime,
        content_type: Option<&str>,
    ) -> impl Future<Output = Result<Option<SignedRequest>>> + Send {
        let _ = (path, expires, content_type);
        async { Ok(None) }
    }

    /// A canonical identifier for `path` in this backend, such as `gs://bucket/prefix/path`.
    ///
    /// Laravel uses it to stop cross-disk moves between two disk configurations that point at the
    /// same backing object, and to name the file in error messages. Returns `None` by default.
    fn location(&self, path: &str) -> Option<String> {
        let _ = path;
        None
    }
}

impl<D: Driver> Driver for Arc<D> {
    async fn read(&self, path: &str) -> Result<ReadFile> {
        self.as_ref().read(path).await
    }

    async fn write(&self, path: &str, contents: ByteStream) -> Result<()> {
        self.as_ref().write(path, contents).await
    }

    async fn metadata(&self, path: &str) -> Result<Metadata> {
        self.as_ref().metadata(path).await
    }

    async fn delete(&self, path: &str) -> Result<()> {
        self.as_ref().delete(path).await
    }

    async fn list(&self, directory: &str, kind: EntryKind, recursive: bool) -> Result<EntryStream> {
        self.as_ref().list(directory, kind, recursive).await
    }

    async fn delete_directory(&self, path: &str) -> Result<()> {
        self.as_ref().delete_directory(path).await
    }

    async fn read_range(&self, path: &str, range: ByteRange) -> Result<Option<ReadFile>> {
        self.as_ref().read_range(path, range).await
    }

    async fn delete_many(&self, paths: &[String]) -> Vec<(String, Error)> {
        self.as_ref().delete_many(paths).await
    }

    async fn make_directory(&self, path: &str) -> Result<()> {
        self.as_ref().make_directory(path).await
    }

    async fn directory_exists(&self, path: &str) -> Result<bool> {
        self.as_ref().directory_exists(path).await
    }

    async fn copy(&self, path: &str, destination: &str) -> Result<bool> {
        self.as_ref().copy(path, destination).await
    }

    async fn rename(&self, path: &str, destination: &str) -> Result<bool> {
        self.as_ref().rename(path, destination).await
    }

    async fn url(&self, path: &str) -> Result<Option<String>> {
        self.as_ref().url(path).await
    }

    async fn temporary_url(
        &self,
        path: &str,
        expires: SystemTime,
        options: TemporaryUrlOptions<'_>,
    ) -> Result<Option<String>> {
        self.as_ref().temporary_url(path, expires, options).await
    }

    async fn temporary_upload_url(
        &self,
        path: &str,
        expires: SystemTime,
        content_type: Option<&str>,
    ) -> Result<Option<SignedRequest>> {
        self.as_ref().temporary_upload_url(path, expires, content_type).await
    }

    fn location(&self, path: &str) -> Option<String> {
        self.as_ref().location(path)
    }
}

pub(super) trait ErasedDriver: Send + Sync + 'static {
    fn read<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<ReadFile>>;
    fn write<'a>(&'a self, path: &'a str, contents: ByteStream) -> BoxFuture<'a, Result<()>>;
    fn metadata<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Metadata>>;
    fn delete<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<()>>;
    fn list<'a>(&'a self, directory: &'a str, kind: EntryKind, recursive: bool) -> BoxFuture<'a, Result<EntryStream>>;
    fn delete_directory<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<()>>;
    fn read_range<'a>(&'a self, path: &'a str, range: ByteRange) -> BoxFuture<'a, Result<Option<ReadFile>>>;
    fn delete_many<'a>(&'a self, paths: &'a [String]) -> BoxFuture<'a, Vec<(String, Error)>>;
    fn make_directory<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<()>>;
    fn directory_exists<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<bool>>;
    fn copy<'a>(&'a self, path: &'a str, destination: &'a str) -> BoxFuture<'a, Result<bool>>;
    fn rename<'a>(&'a self, path: &'a str, destination: &'a str) -> BoxFuture<'a, Result<bool>>;
    fn url<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Option<String>>>;
    fn temporary_url<'a>(
        &'a self,
        path: &'a str,
        expires: SystemTime,
        options: TemporaryUrlOptions<'a>,
    ) -> BoxFuture<'a, Result<Option<String>>>;
    fn temporary_upload_url<'a>(
        &'a self,
        path: &'a str,
        expires: SystemTime,
        content_type: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<SignedRequest>>>;
    fn location(&self, path: &str) -> Option<String>;
}

impl<D: Driver> ErasedDriver for D {
    fn read<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<ReadFile>> {
        Box::pin(Driver::read(self, path))
    }

    fn write<'a>(&'a self, path: &'a str, contents: ByteStream) -> BoxFuture<'a, Result<()>> {
        Box::pin(Driver::write(self, path, contents))
    }

    fn metadata<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Metadata>> {
        Box::pin(Driver::metadata(self, path))
    }

    fn delete<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(Driver::delete(self, path))
    }

    fn list<'a>(&'a self, directory: &'a str, kind: EntryKind, recursive: bool) -> BoxFuture<'a, Result<EntryStream>> {
        Box::pin(Driver::list(self, directory, kind, recursive))
    }

    fn delete_directory<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(Driver::delete_directory(self, path))
    }

    fn read_range<'a>(&'a self, path: &'a str, range: ByteRange) -> BoxFuture<'a, Result<Option<ReadFile>>> {
        Box::pin(Driver::read_range(self, path, range))
    }

    fn delete_many<'a>(&'a self, paths: &'a [String]) -> BoxFuture<'a, Vec<(String, Error)>> {
        Box::pin(Driver::delete_many(self, paths))
    }

    fn make_directory<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(Driver::make_directory(self, path))
    }

    fn directory_exists<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<bool>> {
        Box::pin(Driver::directory_exists(self, path))
    }

    fn copy<'a>(&'a self, path: &'a str, destination: &'a str) -> BoxFuture<'a, Result<bool>> {
        Box::pin(Driver::copy(self, path, destination))
    }

    fn rename<'a>(&'a self, path: &'a str, destination: &'a str) -> BoxFuture<'a, Result<bool>> {
        Box::pin(Driver::rename(self, path, destination))
    }

    fn url<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(Driver::url(self, path))
    }

    fn temporary_url<'a>(
        &'a self,
        path: &'a str,
        expires: SystemTime,
        options: TemporaryUrlOptions<'a>,
    ) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(Driver::temporary_url(self, path, expires, options))
    }

    fn temporary_upload_url<'a>(
        &'a self,
        path: &'a str,
        expires: SystemTime,
        content_type: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<SignedRequest>>> {
        Box::pin(Driver::temporary_upload_url(self, path, expires, content_type))
    }

    fn location(&self, path: &str) -> Option<String> {
        Driver::location(self, path)
    }
}

pub(super) type Factory =
    Arc<dyn Fn(Container, DiskDefinition) -> BoxFuture<'static, Result<Arc<dyn ErasedDriver>>> + Send + Sync>;

#[derive(Default)]
pub struct Factories(pub(super) HashMap<String, Factory>);

impl fmt::Debug for Factories {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Factories").finish_non_exhaustive()
    }
}

/// Storage driver factories, configured before the application boots.
///
/// A disk configured with [`DiskConfig::custom`] names its driver, and the driver's factory
/// creates the disk's backend when the disk is first used. Later registrations replace earlier
/// ones, including the built-in `local`, `s3`, `laravel-cloud`, and `read-through` drivers.
///
/// ```
/// use laravel::Application;
/// use laravel::config::filesystems::DiskConfig;
/// # use laravel::storage::{ByteStream, Driver, EntryKind, EntryStream, Metadata, NotFound, ReadFile};
/// # struct GcsDriver;
/// # impl Driver for GcsDriver {
/// #     async fn read(&self, path: &str) -> laravel::Result<ReadFile> { Err(NotFound::new(path).into()) }
/// #     async fn write(&self, _: &str, _: ByteStream) -> laravel::Result<()> { Ok(()) }
/// #     async fn metadata(&self, path: &str) -> laravel::Result<Metadata> { Err(NotFound::new(path).into()) }
/// #     async fn delete(&self, _: &str) -> laravel::Result<()> { Ok(()) }
/// #     async fn list(&self, _: &str, _: EntryKind, _: bool) -> laravel::Result<EntryStream> {
/// #         Ok(Box::pin(laravel::stream::empty()))
/// #     }
/// #     async fn delete_directory(&self, _: &str) -> laravel::Result<()> { Ok(()) }
/// # }
///
/// Application::configure()
///     .with_config(|config, _| {
///         config.filesystems.add_disk("gcs", DiskConfig::custom("gcs"));
///     })
///     .with_services(|app| {
///         app.storage().extend("gcs", async |_app, _definition| Ok(GcsDriver));
///     });
/// ```
///
/// The factory runs once for each disk that uses the driver, and receives that disk's
/// [`DiskDefinition`]. To use one driver differently in several disks, give each disk its own
/// [settings](crate::config::filesystems::CustomDisk::settings), and read them in the factory with
/// [`DiskDefinition::settings`].
#[derive(Default)]
pub struct Drivers {
    factories: HashMap<String, Factory>,
}

impl fmt::Debug for Drivers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names: Vec<_> = self.factories.keys().collect();
        names.sort();
        f.debug_struct("Drivers").field("drivers", &names).finish()
    }
}

impl Drivers {
    /// Register a storage driver factory under a case-insensitive driver name.
    ///
    /// The factory receives the container, which has the final configuration and resolves services
    /// asynchronously, and the definition of the disk it creates. The factory runs on the disk's
    /// first operation, in a context of its own, as a service's factory does. If the factory fails
    /// or panics, that operation fails, and the next operation calls the factory again.
    ///
    /// The application's `with_services` callbacks run after every provider's `register`, so a
    /// driver that a callback registers replaces a provider's driver of the same name.
    pub fn extend<D, F, Fut>(&mut self, name: &str, factory: F) -> &mut Self
    where
        D: Driver,
        F: Fn(Container, DiskDefinition) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<D>> + Send + 'static,
    {
        self.factories.insert(
            name.to_ascii_lowercase(),
            Arc::new(move |app, definition| {
                let driver = factory(app, definition);
                Box::pin(async move { Ok(Arc::new(driver.await?) as Arc<dyn ErasedDriver>) })
            }),
        );
        self
    }
}

/// Framework-only helpers on [`Drivers`].
pub trait DriversInternals {
    /// Validates configured custom storage drivers and returns their factories unless the
    /// application already bound a [`StorageManager`].
    ///
    /// # Errors
    ///
    /// Fails when a configured custom disk names a driver that isn't registered.
    fn register(self, app: &Bindings) -> Result<Option<Factories>, String>;
}

impl DriversInternals for Drivers {
    fn register(self, app: &Bindings) -> Result<Option<Factories>, String> {
        for (name, disk) in &app.config().filesystems.disks {
            if let DiskConfig::Custom(CustomDisk { driver, .. }) = disk
                && !self.factories.contains_key(&driver.to_ascii_lowercase())
            {
                return Err(format!(
                    "storage disk `{name}` uses driver `{driver}`, which isn't registered"
                ));
            }
        }

        if app.is_bound::<StorageManager>() {
            return Ok(None);
        }

        Ok(Some(Factories(self.factories)))
    }
}

/// The name and configuration of the disk that a driver's factory creates.
#[derive(Debug, Clone)]
pub struct DiskDefinition {
    name: Option<String>,
    config: DiskConfig,
}

impl DiskDefinition {
    pub(super) fn new(name: Option<&str>, config: DiskConfig) -> Self {
        Self {
            name: name.map(str::to_owned),
            config,
        }
    }

    /// The disk's name, as configured, or `None` for an unnamed disk created with
    /// [`storage::build`](super::build).
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The disk's configuration, such as a built-in driver's settings when its factory was
    /// replaced.
    #[must_use]
    pub const fn config(&self) -> &DiskConfig {
        &self.config
    }

    /// The disk's own settings, given with
    /// [`CustomDisk::settings`](crate::config::filesystems::CustomDisk::settings), as the driver's
    /// own type.
    ///
    /// # Errors
    ///
    /// Fails when the disk wasn't given settings, or when the settings have another type.
    pub fn settings<T: 'static>(&self) -> Result<&T> {
        let settings = match &self.config {
            DiskConfig::Custom(CustomDisk { settings, .. }) => settings.as_ref(),
            _ => None,
        };

        match &self.name {
            Some(name) => DriverSettings::downcast(settings, format_args!("storage disk `{name}`")),
            None => DriverSettings::downcast(settings, "unnamed storage disk"),
        }
    }
}

pub(crate) struct Custom {
    pub name: Option<String>,
    pub driver_name: String,
    inner: CustomInner,
}

enum CustomInner {
    Lazy(Box<LazyDriver<DiskDefinition, Arc<dyn ErasedDriver>>>),
    Ready(Arc<dyn ErasedDriver>),
}

impl Custom {
    pub(super) fn lazy(
        name: Option<&str>,
        driver_name: String,
        config: &DiskConfig,
        factory: Factory,
        services: Container,
    ) -> Self {
        let what = match name {
            Some(name) => format!("storage disk `{name}`"),
            None => format!("storage driver `{driver_name}`"),
        };
        let definition = DiskDefinition::new(name, config.clone());
        Self {
            name: name.map(str::to_owned),
            driver_name,
            inner: CustomInner::Lazy(Box::new(LazyDriver::new(what, definition, factory, services))),
        }
    }

    pub(super) fn ready(name: String, driver: Arc<dyn ErasedDriver>) -> Self {
        Self {
            name: Some(name),
            driver_name: "custom".into(),
            inner: CustomInner::Ready(driver),
        }
    }

    pub(super) async fn driver(&self) -> Result<Arc<dyn ErasedDriver>> {
        match &self.inner {
            CustomInner::Lazy(lazy) => lazy.get().await,
            CustomInner::Ready(driver) => Ok(Arc::clone(driver)),
        }
    }

    pub(super) fn built(&self) -> Option<Arc<dyn ErasedDriver>> {
        match &self.inner {
            CustomInner::Lazy(lazy) => lazy.built(),
            CustomInner::Ready(driver) => Some(Arc::clone(driver)),
        }
    }

    pub(super) async fn read(&self, path: &str) -> Result<ReadFile> {
        self.driver().await?.read(path).await
    }

    pub(super) async fn read_range(&self, path: &str, range: ByteRange) -> Result<Option<ReadFile>> {
        self.driver().await?.read_range(path, range).await
    }

    pub(super) async fn write(&self, path: &str, stream: ByteStream) -> Result<()> {
        self.driver().await?.write(path, stream).await
    }

    pub(super) async fn metadata(&self, path: &str) -> Result<Metadata> {
        self.driver().await?.metadata(path).await
    }

    pub(super) async fn delete(&self, path: &str) -> Result<()> {
        self.driver().await?.delete(path).await
    }

    pub(super) async fn delete_many(&self, paths: &[String]) -> Vec<(String, Error)> {
        match self.driver().await {
            Ok(driver) => driver.delete_many(paths).await,
            Err(error) => paths.iter().map(|path| (path.clone(), error.clone())).collect(),
        }
    }

    pub(super) async fn make_directory(&self, path: &str) -> Result<()> {
        self.driver().await?.make_directory(path).await
    }

    pub(super) async fn directory_exists(&self, path: &str) -> Result<bool> {
        self.driver().await?.directory_exists(path).await
    }

    pub(super) async fn delete_directory(&self, path: &str) -> Result<()> {
        self.driver().await?.delete_directory(path).await
    }

    pub(super) fn list(self: Arc<Self>, path: String, recursive: bool, directories: bool) -> EntryStream {
        let kind = if directories {
            EntryKind::Directories
        } else {
            EntryKind::Files
        };
        Box::pin(async_stream::try_stream! {
            let driver = self.driver().await?;
            let mut entries = driver.list(&path, kind, recursive).await?;
            while let Some(entry) = entries.try_next().await? {
                yield entry;
            }
        })
    }

    pub(super) async fn copy(&self, path: &str, destination: &str) -> Result<bool> {
        self.driver().await?.copy(path, destination).await
    }

    pub(super) async fn rename(&self, path: &str, destination: &str) -> Result<bool> {
        self.driver().await?.rename(path, destination).await
    }

    pub(super) async fn url(&self, path: &str) -> Result<Option<String>> {
        self.driver().await?.url(path).await
    }

    pub(super) async fn temporary_url(
        &self,
        path: &str,
        expires: SystemTime,
        options: TemporaryUrlOptions<'_>,
    ) -> Result<Option<String>> {
        self.driver().await?.temporary_url(path, expires, options).await
    }

    pub(super) async fn temporary_upload_url(
        &self,
        path: &str,
        expires: SystemTime,
        content_type: Option<&str>,
    ) -> Result<Option<SignedRequest>> {
        self.driver()
            .await?
            .temporary_upload_url(path, expires, content_type)
            .await
    }

    pub(super) async fn location(&self, path: &str) -> Result<Option<String>> {
        Ok(self.driver().await?.location(path))
    }
}
