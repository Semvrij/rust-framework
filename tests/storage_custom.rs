use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::{Bytes, BytesMut};
use futures_util::{StreamExt, TryStreamExt, stream};
use http::{HeaderMap, HeaderValue, Method, header};
use laravel::Application;
use laravel::config::Env;
use laravel::config::filesystems::{DiskConfig, LocalDisk, ReadThroughDisk};
use laravel::container::Registrar;
use laravel::foundation::{ServiceProvider, StartupError};
use laravel::routing::Params;
use laravel::storage::{
    self, ByteRange, ByteStream, DeleteFailed, Driver, EntryKind, EntryStream, InvalidPath, Metadata, NotFound,
    ReadFile, SignedRequest, TemporaryUrlOptions,
};
use laravel::testing::MakesHttpRequests;
use laravel::time::ToSpan;

#[derive(Clone)]
struct StoredFile {
    bytes: Bytes,
    content_type: Option<String>,
    modified: SystemTime,
}

#[derive(Default)]
struct State {
    files: Mutex<BTreeMap<String, StoredFile>>,
    read_calls: AtomicUsize,
    range_calls: AtomicUsize,
    copy_calls: AtomicUsize,
    rename_calls: AtomicUsize,
    fail_delete: Mutex<BTreeSet<String>>,
    fail_read: Mutex<Option<String>>,
}

#[derive(Clone)]
struct MemoryDriver {
    namespace: String,
    prefix: String,
    state: Arc<State>,
    native_copy: bool,
    native_rename: bool,
    native_range: bool,
    base_url: Option<String>,
    sign_urls: bool,
    location_id: bool,
}

impl MemoryDriver {
    fn new(namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            prefix: String::new(),
            state: Arc::new(State::default()),
            native_copy: false,
            native_rename: false,
            native_range: false,
            base_url: None,
            sign_urls: false,
            location_id: true,
        }
    }

    fn key(&self, path: &str) -> String {
        if self.prefix.is_empty() {
            path.to_owned()
        } else if path.is_empty() {
            self.prefix.trim_end_matches('/').to_owned()
        } else {
            format!("{}{path}", self.prefix)
        }
    }

    fn strip_prefix<'a>(&self, key: &'a str) -> Option<&'a str> {
        if self.prefix.is_empty() {
            Some(key)
        } else {
            key.strip_prefix(&self.prefix)
        }
    }

    fn metadata_for(file: &StoredFile) -> Metadata {
        let mut meta = Metadata::new(file.bytes.len() as u64).last_modified(file.modified);
        if let Some(content_type) = &file.content_type {
            meta = meta.content_type(content_type.clone());
        }
        meta
    }
}

impl Driver for MemoryDriver {
    async fn read(&self, path: &str) -> laravel::Result<ReadFile> {
        self.state.read_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(reason) = self.state.fail_read.lock().unwrap().as_ref() {
            return Err(laravel::Error::msg(reason.clone()));
        }
        let key = self.key(path);
        let file = self
            .state
            .files
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .ok_or_else(|| NotFound::new(path))?;
        let metadata = Self::metadata_for(&file);
        let bytes = file.bytes;
        Ok(ReadFile::new(metadata, Box::pin(stream::once(async { Ok(bytes) }))))
    }

    async fn read_range(&self, path: &str, range: ByteRange) -> laravel::Result<Option<ReadFile>> {
        if !self.native_range {
            return Ok(None);
        }
        self.state.range_calls.fetch_add(1, Ordering::SeqCst);
        let key = self.key(path);
        let file = self
            .state
            .files
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .ok_or_else(|| NotFound::new(path))?;
        let metadata = Self::metadata_for(&file);
        let stream: ByteStream = match range.resolve(metadata.size) {
            Some(bounds) => {
                let slice = file.bytes.slice(bounds.start as usize..bounds.end as usize);
                Box::pin(stream::once(async { Ok(slice) }))
            }
            None => Box::pin(stream::empty()),
        };
        Ok(Some(ReadFile::new(metadata, stream)))
    }

    async fn write(&self, path: &str, mut contents: ByteStream) -> laravel::Result<()> {
        let mut buffer = BytesMut::new();
        while let Some(chunk) = contents.next().await {
            buffer.extend_from_slice(&chunk?);
        }
        let content_type = if path.ends_with(".txt") {
            Some("text/plain".to_owned())
        } else {
            None
        };
        let key = self.key(path);
        self.state.files.lock().unwrap().insert(
            key,
            StoredFile {
                bytes: buffer.freeze(),
                content_type,
                modified: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            },
        );
        Ok(())
    }

    async fn metadata(&self, path: &str) -> laravel::Result<Metadata> {
        let key = self.key(path);
        let files = self.state.files.lock().unwrap();
        let file = files.get(&key).ok_or_else(|| NotFound::new(path))?;
        Ok(Self::metadata_for(file))
    }

    async fn delete(&self, path: &str) -> laravel::Result<()> {
        if self.state.fail_delete.lock().unwrap().contains(path) {
            return Err(laravel::Error::msg("refused"));
        }
        let key = self.key(path);
        self.state.files.lock().unwrap().remove(&key);
        Ok(())
    }

    async fn list(&self, directory: &str, kind: EntryKind, recursive: bool) -> laravel::Result<EntryStream> {
        let prefix = if directory.is_empty() {
            String::new()
        } else {
            format!("{directory}/")
        };
        let mut results = BTreeSet::new();
        let files = self.state.files.lock().unwrap();
        for key in files.keys() {
            let Some(path) = self.strip_prefix(key) else {
                continue;
            };
            let Some(rest) = path.strip_prefix(&prefix) else {
                continue;
            };
            if rest.is_empty() {
                continue;
            }
            match kind {
                EntryKind::Files => {
                    if recursive || !rest.contains('/') {
                        results.insert(path.to_owned());
                    }
                }
                EntryKind::Directories => {
                    let mut parts = rest.split('/').collect::<Vec<_>>();
                    parts.pop();
                    if parts.is_empty() {
                        continue;
                    }
                    if recursive {
                        let mut current = directory.to_owned();
                        for part in parts {
                            if !current.is_empty() {
                                current.push('/');
                            }
                            current.push_str(part);
                            results.insert(current.clone());
                        }
                    } else {
                        let direct = if directory.is_empty() {
                            parts[0].to_owned()
                        } else {
                            format!("{directory}/{}", parts[0])
                        };
                        results.insert(direct);
                    }
                }
            }
        }
        Ok(Box::pin(stream::iter(results.into_iter().map(Ok))))
    }

    async fn delete_directory(&self, path: &str) -> laravel::Result<()> {
        let prefix = format!("{}/", self.key(path));
        let mut files = self.state.files.lock().unwrap();
        let keys: Vec<String> = files.keys().filter(|key| key.starts_with(&prefix)).cloned().collect();
        for key in keys {
            files.remove(&key);
        }
        Ok(())
    }

    async fn copy(&self, path: &str, destination: &str) -> laravel::Result<bool> {
        if !self.native_copy {
            return Ok(false);
        }
        self.state.copy_calls.fetch_add(1, Ordering::SeqCst);
        let mut files = self.state.files.lock().unwrap();
        let source = files.get(&self.key(path)).cloned().ok_or_else(|| NotFound::new(path))?;
        files.insert(self.key(destination), source);
        Ok(true)
    }

    async fn rename(&self, path: &str, destination: &str) -> laravel::Result<bool> {
        if !self.native_rename {
            return Ok(false);
        }
        self.state.rename_calls.fetch_add(1, Ordering::SeqCst);
        let mut files = self.state.files.lock().unwrap();
        let source = files.remove(&self.key(path)).ok_or_else(|| NotFound::new(path))?;
        files.insert(self.key(destination), source);
        Ok(true)
    }

    async fn url(&self, path: &str) -> laravel::Result<Option<String>> {
        Ok(self
            .base_url
            .as_ref()
            .map(|base| format!("{}/{}", base.trim_end_matches('/'), self.key(path))))
    }

    async fn temporary_url(
        &self,
        path: &str,
        expires: SystemTime,
        options: TemporaryUrlOptions<'_>,
    ) -> laravel::Result<Option<String>> {
        if !self.sign_urls {
            return Ok(None);
        }
        let secs = expires.duration_since(UNIX_EPOCH).unwrap().as_secs();
        let mut url = format!("https://signed.example.test/{}?expires={secs}", self.key(path));
        if let Some(disposition) = options.content_disposition {
            let _ = write!(url, "&disposition={disposition}");
        }
        if let Some(content_type) = options.content_type {
            let _ = write!(url, "&type={content_type}");
        }
        Ok(Some(url))
    }

    async fn temporary_upload_url(
        &self,
        path: &str,
        expires: SystemTime,
        content_type: Option<&str>,
    ) -> laravel::Result<Option<SignedRequest>> {
        if !self.sign_urls {
            return Ok(None);
        }
        let secs = expires.duration_since(UNIX_EPOCH).unwrap().as_secs();
        let mut headers = HeaderMap::new();
        headers.insert("x-custom-upload", HeaderValue::from_static("1"));
        if let Some(content_type) = content_type {
            headers.insert(header::CONTENT_TYPE, HeaderValue::try_from(content_type)?);
        }
        Ok(Some(SignedRequest::new(
            format!("https://upload.example.test/{}?expires={secs}", self.key(path)),
            Method::PUT,
            headers,
        )))
    }

    fn location(&self, path: &str) -> Option<String> {
        self.location_id
            .then(|| format!("mem://{}/{}", self.namespace, self.key(path)))
    }
}

/// A driver implementing only the six required methods, exercising every default implementation.
struct MinimalDriver(MemoryDriver);

impl Driver for MinimalDriver {
    async fn read(&self, path: &str) -> laravel::Result<ReadFile> {
        self.0.read(path).await
    }

    async fn write(&self, path: &str, contents: ByteStream) -> laravel::Result<()> {
        self.0.write(path, contents).await
    }

    async fn metadata(&self, path: &str) -> laravel::Result<Metadata> {
        self.0.metadata(path).await
    }

    async fn delete(&self, path: &str) -> laravel::Result<()> {
        self.0.delete(path).await
    }

    async fn list(&self, directory: &str, kind: EntryKind, recursive: bool) -> laravel::Result<EntryStream> {
        self.0.list(directory, kind, recursive).await
    }

    async fn delete_directory(&self, path: &str) -> laravel::Result<()> {
        self.0.delete_directory(path).await
    }
}

#[derive(Debug, Clone)]
struct BucketSettings {
    bucket: String,
    prefix: String,
}

#[derive(Clone)]
struct SharedEndpoint(String);

#[test]
fn unregistered_custom_driver_fails_application_startup() {
    let error = Application::configure()
        .replace_env(Env::default())
        .with_config(|config, _| {
            config.filesystems.add_disk("gcs", DiskConfig::custom("gcs"));
        })
        .try_create()
        .unwrap_err();

    assert!(
        matches!(error, StartupError::Storage(ref message) if message.contains("storage disk `gcs` uses driver `gcs`, which isn't registered")),
        "unexpected error: {error:?}"
    );
}

#[tokio::test]
async fn custom_driver_factory_is_lazy_receives_container_and_settings_and_retries_after_failure() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_in_factory = Arc::clone(&calls);
    let seen_names = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let seen_names_in_factory = Arc::clone(&seen_names);

    let app = Application::configure()
        .replace_env(Env::default())
        .with_config(|config, _| {
            config.filesystems.add_disk(
                "media",
                DiskConfig::custom("MEM").settings(BucketSettings {
                    bucket: "acme-media".into(),
                    prefix: "assets/".into(),
                }),
            );
        })
        .with_services(move |app| {
            app.singleton(|_| async { Ok(SharedEndpoint("https://cdn.example.test".into())) });
            app.storage().extend("mem", move |app, definition| {
                let calls = Arc::clone(&calls_in_factory);
                let seen_names = Arc::clone(&seen_names_in_factory);
                async move {
                    let attempt = calls.fetch_add(1, Ordering::SeqCst);
                    if attempt == 0 {
                        return Err(laravel::Error::msg("transient auth failure"));
                    }
                    seen_names.lock().unwrap().push(definition.name().map(str::to_owned));
                    let settings = definition.settings::<BucketSettings>()?;
                    let endpoint = app.resolve::<SharedEndpoint>().await?;
                    let mut driver = MemoryDriver::new(&settings.bucket);
                    driver.prefix = settings.prefix.clone();
                    driver.base_url = Some(endpoint.0.clone());
                    Ok(driver)
                }
            });
        })
        .create();

    app.scope(async || {
        // Looking up the disk must not invoke the factory yet...
        let disk = storage::disk("media")?;
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // First operation fails because the factory fails on attempt 0...
        let error = disk.put("logo.txt", "v1").await.unwrap_err();
        assert!(
            error.to_string().contains("failed to create storage disk `media`"),
            "{error:#}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Next operation retries the factory and succeeds, then reuses the built driver...
        disk.put("logo.txt", "v2").await?;
        assert_eq!(disk.get("logo.txt").await?, "v2");
        assert_eq!(disk.url("logo.txt").await?, "https://cdn.example.test/assets/logo.txt");
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // `storage::build` creates an unnamed disk (`definition.name() == None`)...
        let built = storage::build(DiskConfig::custom("mem").settings(BucketSettings {
            bucket: "ephemeral".into(),
            prefix: String::new(),
        }))?;
        built.put("note.txt", "hello").await?;
        assert_eq!(built.get("note.txt").await?, "hello");
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(*seen_names.lock().unwrap(), [Some("media".to_owned()), None]);

        let missing_driver = storage::build(DiskConfig::custom("missing")).unwrap_err();
        assert!(
            missing_driver
                .to_string()
                .contains("disk driver `missing` isn't registered")
        );

        Ok::<_, laravel::Error>(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn custom_driver_supports_crud_listings_read_through_uploads_and_faking() {
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().to_path_buf();
    let factory_calls = Arc::new(AtomicUsize::new(0));
    let factory_calls_clone = Arc::clone(&factory_calls);

    let app = Application::configure()
        .replace_env(Env::default())
        .with_config(move |config, _| {
            config.app.base_path = root_path;
            config.filesystems.add_disk("local", LocalDisk::new("local"));
            config.filesystems.add_disk("cloud", DiskConfig::custom("cloud"));
            config.filesystems.add_disk("faked", DiskConfig::custom("never-called"));
            config
                .filesystems
                .add_disk("through", ReadThroughDisk::new("local", "cloud"));
        })
        .with_services(move |app| {
            app.storage().extend("cloud", async |_, _| {
                let mut driver = MemoryDriver::new("cloud-bucket");
                driver.native_copy = true;
                driver.sign_urls = true;
                driver.base_url = Some("https://files.example.test".into());
                Ok(driver)
            });
            app.storage().extend("never-called", move |_, _| {
                let calls = Arc::clone(&factory_calls_clone);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(MemoryDriver::new("unused"))
                }
            });
        })
        .create();

    app.scope(async || {
        // Faking a custom disk replaces it with a local fake without calling its factory...
        let fake = storage::fake("faked")?;
        fake.put("a.txt", "fake").await?;
        fake.assert_contents("a.txt", "fake").await;
        assert_eq!(factory_calls.load(Ordering::SeqCst), 0);

        let cloud = storage::disk("cloud")?;
        assert!(cloud.path("a.txt")?.is_none());
        #[cfg(feature = "s3")]
        assert!(cloud.s3_bucket().await.is_err());

        // Missing file returns NotFound, and metadata / exists / missing agree...
        assert!(cloud.missing("missing.txt").await?);
        assert!(cloud.get("missing.txt").await.unwrap_err().is::<NotFound>());

        cloud.put("reports/2026/q1.txt", "revenue").await?;
        cloud.put("reports/summary.txt", "total").await?;
        assert!(cloud.exists("reports/summary.txt").await?);
        assert_eq!(cloud.size("reports/summary.txt").await?, 5);
        assert_eq!(
            cloud.mime_type("reports/summary.txt").await?.as_deref(),
            Some("text/plain")
        );
        assert_eq!(
            cloud.last_modified("reports/summary.txt").await?,
            Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        );

        let direct_files: Vec<_> = cloud.files("reports").try_collect().await?;
        assert_eq!(direct_files, ["reports/summary.txt"]);
        let all_files: Vec<_> = cloud.all_files("reports").try_collect().await?;
        assert_eq!(all_files, ["reports/2026/q1.txt", "reports/summary.txt"]);
        let dirs: Vec<_> = cloud.directories("reports").try_collect().await?;
        assert_eq!(dirs, ["reports/2026"]);
        assert!(cloud.directory_exists("reports").await?);
        assert!(!cloud.directory_exists("nope").await?);

        // URLs and signed download / upload URLs...
        assert_eq!(
            cloud.url("reports/summary.txt").await?,
            "https://files.example.test/reports/summary.txt"
        );
        let signed = cloud
            .download("reports/summary.txt")?
            .name("Summary.txt")
            .content_type("text/plain")
            .temporary_url(5.minutes())
            .await?;
        assert!(
            signed.starts_with("https://signed.example.test/reports/summary.txt?expires="),
            "{signed}"
        );
        assert!(
            signed.contains("disposition=attachment; filename=\"Summary.txt\""),
            "{signed}"
        );
        assert!(signed.contains("type=text/plain"), "{signed}");

        let upload = cloud
            .temporary_upload_url_with_type("incoming/new.txt", 5.minutes(), "text/plain")
            .await?;
        assert_eq!(upload.method, Method::PUT);
        assert!(
            upload
                .url
                .starts_with("https://upload.example.test/incoming/new.txt?expires=")
        );
        assert_eq!(upload.headers.get("x-custom-upload").unwrap(), "1");
        assert_eq!(upload.headers.get(header::CONTENT_TYPE).unwrap(), "text/plain");

        // Read-through promotes from the custom fallback into the local primary...
        let through = storage::disk("through")?;
        let local = storage::disk("local")?;
        assert!(local.missing("reports/summary.txt").await?);
        assert_eq!(through.get("reports/summary.txt").await?, "total");
        assert_eq!(local.get("reports/summary.txt").await?, "total");

        // Cross-disk copy from local to custom...
        local.put("from-local.txt", "copied").await?;
        local.copy_to_disk(&cloud, "from-local.txt").await?;
        assert_eq!(cloud.get("from-local.txt").await?, "copied");

        // delete_directory removes nested objects...
        cloud.delete_directory("reports").await?;
        assert!(cloud.missing("reports/2026/q1.txt").await?);
        assert!(cloud.missing("reports/summary.txt").await?);

        Ok::<_, laravel::Error>(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn native_copy_rename_streaming_fallback_and_partial_delete_failures() {
    let app = Application::configure().replace_env(Env::default()).create();

    app.scope(async || {
        let manager = storage::manager();

        // Minimal driver: streaming copy/move, default delete_many, unsupported URLs...
        let minimal = MemoryDriver::new("minimal");
        let minimal_state = Arc::clone(&minimal.state);
        minimal_state.fail_delete.lock().unwrap().insert("locked.txt".into());
        manager.add_disk("minimal", MinimalDriver(minimal));

        let disk = storage::disk("minimal")?;
        disk.put("a.txt", "alpha").await?;
        disk.put("locked.txt", "stay").await?;
        disk.copy("a.txt", "b.txt").await?;
        assert_eq!(disk.get("b.txt").await?, "alpha");
        disk.move_to("b.txt", "c.txt").await?;
        assert!(disk.missing("b.txt").await?);
        assert_eq!(disk.get("c.txt").await?, "alpha");

        let delete_err = disk.delete_many(["a.txt", "locked.txt"]).await.unwrap_err();
        let failed = delete_err.downcast_ref::<DeleteFailed>().expect("DeleteFailed");
        assert_eq!(failed.failures().len(), 1);
        assert_eq!(failed.failures()[0].0, "locked.txt");
        assert!(disk.missing("a.txt").await?);
        assert!(disk.exists("locked.txt").await?);

        assert!(
            disk.url("c.txt")
                .await
                .unwrap_err()
                .to_string()
                .contains("no public URL")
        );
        assert!(
            disk.temporary_url("c.txt", 5.minutes())
                .await
                .unwrap_err()
                .to_string()
                .contains("doesn't support temporary URLs")
        );
        assert!(
            disk.temporary_upload_url("c.txt", 5.minutes())
                .await
                .unwrap_err()
                .to_string()
                .contains("doesn't support temporary upload URLs")
        );

        // Native copy + rename driver avoids streaming on copy and avoids copy+delete on move_to...
        let mut native = MemoryDriver::new("native");
        native.native_copy = true;
        native.native_rename = true;
        let native_state = Arc::clone(&native.state);
        manager.add_disk("native", native);

        let native_disk = storage::disk("native")?;
        native_disk.put("one.txt", "data").await?;
        native_disk.copy("one.txt", "two.txt").await?;
        assert_eq!(native_state.copy_calls.load(Ordering::SeqCst), 1);
        assert_eq!(native_state.read_calls.load(Ordering::SeqCst), 0);

        native_disk.move_to("two.txt", "three.txt").await?;
        assert_eq!(native_state.rename_calls.load(Ordering::SeqCst), 1);
        assert_eq!(native_state.copy_calls.load(Ordering::SeqCst), 1);
        assert!(native_disk.missing("two.txt").await?);
        assert_eq!(native_disk.get("three.txt").await?, "data");

        // Error context includes the driver's location...
        *native_state.fail_read.lock().unwrap() = Some("boom".into());
        let read_err = native_disk.get("three.txt").await.unwrap_err();
        assert!(
            read_err.to_string().contains("can't read `mem://native/three.txt`"),
            "{read_err:#}"
        );

        Ok::<_, laravel::Error>(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cross_disk_alias_moves_are_rejected_while_distinct_disks_succeed() {
    let shared_state = Arc::new(State::default());
    let shared_for_factory = Arc::clone(&shared_state);

    let app = Application::configure()
        .replace_env(Env::default())
        .with_config(|config, _| {
            config.filesystems.add_disk(
                "root",
                DiskConfig::custom("shared").settings(BucketSettings {
                    bucket: "same-bucket".into(),
                    prefix: String::new(),
                }),
            );
            config.filesystems.add_disk(
                "media",
                DiskConfig::custom("shared").settings(BucketSettings {
                    bucket: "same-bucket".into(),
                    prefix: "media/".into(),
                }),
            );
            config.filesystems.add_disk(
                "other",
                DiskConfig::custom("isolated").settings(BucketSettings {
                    bucket: "other-bucket".into(),
                    prefix: String::new(),
                }),
            );
        })
        .with_services(move |app| {
            let shared = Arc::clone(&shared_for_factory);
            app.storage().extend("shared", move |_, definition| {
                let state = Arc::clone(&shared);
                async move {
                    let settings = definition.settings::<BucketSettings>()?;
                    let mut driver = MemoryDriver::new(&settings.bucket);
                    driver.prefix = settings.prefix.clone();
                    driver.state = state;
                    Ok(driver)
                }
            });
            app.storage().extend("isolated", async |_, definition| {
                let settings = definition.settings::<BucketSettings>()?;
                Ok(MemoryDriver::new(&settings.bucket))
            });
        })
        .create();

    app.scope(async || {
        let root = storage::disk("root")?;
        let media = storage::disk("media")?;
        let other = storage::disk("other")?;

        root.put("media/photo.txt", "original").await?;
        assert_eq!(media.get("photo.txt").await?, "original");

        // Moving across aliased prefix disks onto the same underlying key must fail without deleting...
        let error = root
            .move_to_disk_as(&media, "media/photo.txt", "photo.txt")
            .await
            .unwrap_err();
        assert!(error.is::<InvalidPath>(), "{error:#}");
        assert_eq!(root.get("media/photo.txt").await?, "original");
        assert_eq!(media.get("photo.txt").await?, "original");

        // Moving to a distinct custom bucket under the same path succeeds...
        media.move_to_disk(&other, "photo.txt").await?;
        assert!(media.missing("photo.txt").await?);
        assert_eq!(other.get("photo.txt").await?, "original");

        Ok::<_, laravel::Error>(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn http_downloads_and_byte_ranges_work_with_fallback_slicing_and_native_range_reads() {
    let fallback_driver = MemoryDriver::new("fallback-range");
    let fallback_state = Arc::clone(&fallback_driver.state);

    let mut native_driver = MemoryDriver::new("native-range");
    native_driver.native_range = true;
    let native_state = Arc::clone(&native_driver.state);

    let app = Application::configure()
        .replace_env(Env::default())
        .with_config(|config, _| {
            config.filesystems.add_disk("fallback", DiskConfig::custom("fallback"));
            config.filesystems.add_disk("native", DiskConfig::custom("native"));
        })
        .with_services(move |app| {
            app.storage()
                .extend("fallback", move |_, _| {
                    let fallback = fallback_driver.clone();
                    async move { Ok(fallback) }
                })
                .extend("native", move |_, _| {
                    let native = native_driver.clone();
                    async move { Ok(native) }
                });
        })
        .with_routing(|routing, _| {
            routing.routes(|route| {
                route.get("/fallback/{path}", |Params(path): Params<String>| async move {
                    storage::disk("fallback")?.response(&path)
                });
                route.get("/native/{path}", |Params(path): Params<String>| async move {
                    storage::disk("native")?.response(&path)
                });
            });
        })
        .create();

    app.scope(async || {
        storage::disk("fallback")?.put("digits.txt", "0123456789").await?;
        storage::disk("native")?.put("digits.txt", "0123456789").await?;
        Ok::<_, laravel::Error>(())
    })
    .await
    .unwrap();

    // Fallback driver (read_range returns Ok(None)): Laravel slices the full stream...
    let response = app.get("/fallback/digits.txt").header("range", "bytes=2-5").await;
    response
        .assert_status(206)
        .assert_header("content-range", "bytes 2-5/10")
        .assert_header("content-length", "4");
    assert_eq!(response.text(), "2345");

    let suffix = app.get("/fallback/digits.txt").header("range", "bytes=-3").await;
    suffix.assert_status(206).assert_header("content-range", "bytes 7-9/10");
    assert_eq!(suffix.text(), "789");

    // Invalid range syntax returns 416 via metadata without reading the body...
    let reads_before = fallback_state.read_calls.load(Ordering::SeqCst);
    app.get("/fallback/digits.txt")
        .header("range", "bytes=abc-def")
        .await
        .assert_status(416)
        .assert_header("content-range", "bytes */10");
    assert_eq!(fallback_state.read_calls.load(Ordering::SeqCst), reads_before);

    app.get("/fallback/missing.txt").await.assert_status(404);

    // Native range driver: read_range handles partial reads without calling full `read`...
    assert_eq!(native_state.read_calls.load(Ordering::SeqCst), 0);
    let partial = app.get("/native/digits.txt").header("range", "bytes=3-6").await;
    partial
        .assert_status(206)
        .assert_header("content-range", "bytes 3-6/10");
    assert_eq!(partial.text(), "3456");

    let open_ended = app.get("/native/digits.txt").header("range", "bytes=7-").await;
    open_ended
        .assert_status(206)
        .assert_header("content-range", "bytes 7-9/10");
    assert_eq!(open_ended.text(), "789");

    app.get("/native/digits.txt")
        .header("range", "bytes=99-120")
        .await
        .assert_status(416)
        .assert_header("content-range", "bytes */10");

    assert_eq!(native_state.read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(native_state.range_calls.load(Ordering::SeqCst), 3);
}

struct ProviderA;

impl ServiceProvider for ProviderA {
    fn register(&self, app: &mut Registrar) {
        app.storage().extend("pkg", async |_, _| {
            let mut driver = MemoryDriver::new("from-provider");
            driver.base_url = Some("https://provider.example.test".into());
            Ok(driver)
        });
    }
}

#[tokio::test]
async fn with_services_overrides_provider_driver_and_can_replace_builtin_drivers() {
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(ProviderA);
        })
        .with_config(|config, _| {
            config.filesystems.add_disk("pkg", DiskConfig::custom("pkg"));
        })
        .with_services(|app| {
            app.storage()
                .extend("pkg", async |_, _| {
                    let mut driver = MemoryDriver::new("from-app");
                    driver.base_url = Some("https://app.example.test".into());
                    Ok(driver)
                })
                .extend("local", async |_, definition| {
                    assert!(matches!(definition.config(), DiskConfig::Local(_)));
                    let mut driver = MemoryDriver::new("custom-local");
                    driver.base_url = Some("https://custom-local.example.test".into());
                    Ok(driver)
                });
        })
        .create();

    app.scope(async || {
        assert_eq!(
            storage::disk("pkg")?.url("a.txt").await?,
            "https://app.example.test/a.txt"
        );
        assert_eq!(
            storage::disk("local")?.url("a.txt").await?,
            "https://custom-local.example.test/a.txt"
        );
        Ok::<_, laravel::Error>(())
    })
    .await
    .unwrap();
}
