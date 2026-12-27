use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead as _, BufReader, PipeReader, PipeWriter, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::executable::Executable;
use super::visit::Visit;

const PAGE_SCRIPT: &str = include_str!("page.js");
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const LOG_LINES: usize = 10;
const SHARED_MEMORY_MINIMUM_KB: u64 = 256 * 1024;
const ARGUMENTS: [&str; 23] = [
    "--remote-debugging-pipe",
    "--no-sandbox",
    // Keep the clicks and keys that reach a page before it first paints...
    "--allow-pre-commit-input",
    "--window-size=1280,720",
    "--lang=en-US",
    "--accept-lang=en-US",
    "--ignore-certificate-errors-spki-list=OnSxjPKXfZ+Pq7YggcZjbvMU2SsfsOTr5KlUC4NvGXc=",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-background-networking",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--disable-component-update",
    "--disable-default-apps",
    "--disable-hang-monitor",
    "--disable-popup-blocking",
    "--disable-prompt-on-repost",
    "--disable-sync",
    // Random local ports make a few connections fail on Windows, in Chrome 160 and older...
    "--disable-features=Translate,TcpPortRandomizationWin",
    "--disable-smooth-scrolling",
    "--metrics-recording-only",
    "--password-store=basic",
    "--use-mock-keychain",
];
const HEADLESS_ARGUMENTS: [&str; 4] = [
    "--headless",
    "--hide-scrollbars",
    // Run WebGL on machines without a graphics card...
    "--enable-unsafe-swiftshader",
    "--blink-settings=primaryHoverType=2,availableHoverTypes=2,primaryPointerType=4,availablePointerTypes=4",
];

pub(super) type Failure = String;

pub(super) const TAB_CLOSED: &str = "the tab closed";
pub(super) const TAB_CRASHED: &str = "the tab crashed";
const QUIT: &str = "Chrome quit";
const UNANSWERED: &str = "Chrome didn't answer";

pub(super) fn network(is_offline: bool) -> Value {
    json!({ "offline": is_offline, "latency": 0, "downloadThroughput": -1, "uploadThroughput": -1 })
}

pub(super) fn color_scheme(scheme: &str) -> Value {
    json!({ "features": [{ "name": "prefers-color-scheme", "value": scheme }] })
}

pub(super) fn is_unanswered(failure: &str) -> bool {
    failure == TAB_CRASHED || failure.starts_with(QUIT) || failure.starts_with(UNANSWERED)
}

#[derive(Debug)]
pub(super) struct Chrome {
    /// The pipe that keeps Chrome alive and the pipe that commands it, in the order they close.
    pipes: Mutex<Option<(PipeWriter, PipeWriter)>>,
    connection: Mutex<Connection>,
    last_id: AtomicU64,
    has_quit: AtomicBool,
    log: PathBuf,
}

#[derive(Debug, Default)]
struct Connection {
    replies: HashMap<u64, PendingReply>,
    visits: HashMap<String, Arc<Visit>>,
    sessions: HashMap<String, Arc<Visit>>,
}

#[derive(Debug)]
struct PendingReply {
    session: Option<String>,
    sender: oneshot::Sender<Result<Value, Failure>>,
}

#[derive(Debug)]
pub(super) struct Reply<'a> {
    chrome: &'a Chrome,
    method: &'static str,
    receiver: oneshot::Receiver<Result<Value, Failure>>,
}

impl Reply<'_> {
    pub(super) async fn receive(self) -> Result<Value, Failure> {
        match tokio::time::timeout(COMMAND_TIMEOUT, self.receiver).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => Err(self.chrome.quit()),
            Err(_) => Err(format!("{UNANSWERED} `{}` within {COMMAND_TIMEOUT:?}", self.method)),
        }
    }
}

impl Chrome {
    pub(super) fn of_slot(slot: usize, executable: &Executable) -> Result<Arc<Self>, Failure> {
        static RUNNING: Mutex<BTreeMap<usize, Arc<Chrome>>> = Mutex::new(BTreeMap::new());

        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(chrome) = running.get(&slot)
            && !chrome.has_quit()
        {
            return Ok(Arc::clone(chrome));
        }

        let chrome = Self::start(slot, executable)
            .map_err(|error| format!("Chrome `{}` couldn't start: {error}", executable.path.display()))?;
        running.insert(slot, Arc::clone(&chrome));

        Ok(chrome)
    }

    fn start(slot: usize, executable: &Executable) -> std::io::Result<Arc<Self>> {
        let directory = super::directory();
        let log = directory.join(format!("chrome-{slot}.log"));
        let (alive, lifeline) = std::io::pipe()?;
        let (input, commands) = std::io::pipe()?;
        let (events, output) = std::io::pipe()?;

        let mut command = piped_command(executable, &log, &alive, &input, &output)?;
        command.args(ARGUMENTS).env("LANGUAGE", "en_US").env("TZ", "UTC");
        let profile_lock = if executable.is_headless() {
            command.args(HEADLESS_ARGUMENTS);
            None
        } else {
            let (profile, lock) = new_profile(&directory, slot)?;
            command
                .arg("--no-startup-window")
                .arg(format!("--user-data-dir={}", profile.display()));
            Some(lock)
        };
        let child = command.args(environment_arguments()).spawn()?;
        // Close our copies of Chrome's ends, so each side sees when the other is gone...
        drop((command, alive, input, output));

        let chrome = Arc::new(Self {
            pipes: Mutex::new(Some((lifeline, commands))),
            connection: Mutex::default(),
            last_id: AtomicU64::new(0),
            has_quit: AtomicBool::new(false),
            log,
        });

        let reader = Arc::clone(&chrome);
        std::thread::Builder::new()
            .name(format!("chrome-{slot}"))
            .spawn(move || {
                reader.read(events, child);
                drop(profile_lock);
            })?;

        chrome.notify(
            None,
            "Target.setAutoAttach",
            &json!({
                "autoAttach": true,
                "waitForDebuggerOnStart": true,
                "flatten": true,
                "filter": [{ "type": "page" }, { "type": "shared_worker" }, { "type": "service_worker" }],
            }),
        );

        Ok(chrome)
    }

    fn connection(&self) -> MutexGuard<'_, Connection> {
        self.connection.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) async fn call(
        &self,
        session: Option<&str>,
        method: &'static str,
        params: &Value,
    ) -> Result<Value, Failure> {
        self.send(session, method, params)?.receive().await
    }

    pub(super) fn notify(&self, session: Option<&str>, method: &'static str, params: &Value) {
        let _ = self.send(session, method, params);
    }

    pub(super) fn send(
        &self,
        session: Option<&str>,
        method: &'static str,
        params: &Value,
    ) -> Result<Reply<'_>, Failure> {
        let id = self.last_id.fetch_add(1, Ordering::Relaxed) + 1;
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            message["sessionId"] = session.into();
        }
        let message = format!("{message}\0");

        let (sender, receiver) = oneshot::channel();
        self.connection().replies.insert(
            id,
            PendingReply {
                session: session.map(str::to_owned),
                sender,
            },
        );

        let written = match &mut *self.pipes.lock().unwrap_or_else(PoisonError::into_inner) {
            Some((_, commands)) => commands.write_all(message.as_bytes()).is_ok(),
            None => false,
        };
        if !written || self.has_quit() {
            self.connection().replies.remove(&id);

            return Err(self.quit());
        }

        Ok(Reply {
            chrome: self,
            method,
            receiver,
        })
    }

    pub(super) fn add_visit(&self, context: &str, visit: Arc<Visit>) {
        self.connection().visits.insert(context.to_owned(), visit);
    }

    pub(super) fn sessions_of(&self, visit: &Arc<Visit>) -> Vec<String> {
        self.connection()
            .sessions
            .iter()
            .filter(|(session, owner)| Arc::ptr_eq(owner, visit) && !visit.has_worker(session))
            .map(|(session, _)| session.clone())
            .collect()
    }

    pub(super) fn remove_visit(&self, context: &str) {
        let removed = self.connection().visits.remove(context);
        drop(removed);

        self.notify(
            None,
            "Target.disposeBrowserContext",
            &json!({ "browserContextId": context }),
        );
    }

    pub(super) fn close(&self) {
        self.has_quit.store(true, Ordering::Release);
        let pipes = self.pipes.lock().unwrap_or_else(PoisonError::into_inner).take();
        drop(pipes);
    }

    pub(super) fn has_quit(&self) -> bool {
        self.has_quit.load(Ordering::Acquire)
    }

    pub(super) fn quit(&self) -> Failure {
        let log = std::fs::read(&self.log).unwrap_or_default();
        let log = String::from_utf8_lossy(&log);
        let lines: Vec<&str> = log.lines().collect();
        if lines.is_empty() {
            return QUIT.to_owned();
        }

        format!(
            "{QUIT}. The end of its log:\n{}",
            lines[lines.len().saturating_sub(LOG_LINES)..].join("\n")
        )
    }

    fn read(self: &Arc<Self>, events: PipeReader, mut child: Child) {
        let mut events = BufReader::new(events);
        let mut message = Vec::new();
        while events.read_until(0, &mut message).is_ok_and(|length| length > 0) {
            message.pop();
            if let Ok(message) = serde_json::from_slice(&message) {
                self.receive(message);
            }
            message.clear();
        }

        self.close();
        let _ = child.wait();

        let Connection { replies, sessions, .. } = std::mem::take(&mut *self.connection());
        drop(replies);
        for (session, visit) in sessions {
            visit.closed(&session);
        }
    }

    fn receive(self: &Arc<Self>, mut message: Value) {
        if let Some(id) = message["id"].as_u64() {
            let pending = self.connection().replies.remove(&id);
            if let Some(pending) = pending {
                let _ = pending.sender.send(match message["error"]["message"].as_str() {
                    Some(error) => Err(error.to_owned()),
                    None => Ok(message["result"].take()),
                });
            }

            return;
        }

        let params = &message["params"];
        match (message["sessionId"].as_str(), message["method"].as_str()) {
            (None, Some("Target.attachedToTarget")) => self.attach(params),
            (Some(tab), Some("Target.attachedToTarget")) => self.attach_worker(tab, params),
            (_, Some("Target.detachedFromTarget")) => self.detach(params),
            (Some(session), Some(event)) => {
                let visit = self.connection().sessions.get(session).cloned();
                let Some(visit) = visit else {
                    return;
                };

                if visit.receive(session, event, params) {
                    self.notify(Some(session), "Page.handleJavaScriptDialog", &json!({ "accept": true }));
                }
                if event == "Inspector.targetCrashed" {
                    self.fail_commands(session, TAB_CRASHED);
                }
            }
            _ => {}
        }
    }

    fn attach(self: &Arc<Self>, params: &Value) {
        let Some(session) = params["sessionId"].as_str() else {
            return;
        };
        let target = &params["targetInfo"];

        let visit = {
            let mut connection = self.connection();
            let visit = target["browserContextId"]
                .as_str()
                .and_then(|context| connection.visits.get(context).cloned());
            if let Some(visit) = &visit {
                connection.sessions.insert(session.to_owned(), Arc::clone(visit));
            }
            visit
        };

        let Some(visit) = visit else {
            // This is a tab or worker of a visit that just ended...
            self.notify(Some(session), "Runtime.runIfWaitingForDebugger", &json!({}));
            self.notify(None, "Target.detachFromTarget", &json!({ "sessionId": session }));

            return;
        };

        if target["type"] != "page" {
            let chrome = Arc::clone(self);
            let session = session.to_owned();
            std::thread::spawn(move || chrome.start_worker(&session, &visit));

            return;
        }

        if let Some(size) = visit.size() {
            self.notify(Some(session), "Emulation.setDeviceMetricsOverride", &size);
        }
        if visit.is_offline() {
            self.notify(Some(session), "Network.emulateNetworkConditions", &network(true));
        }
        for (method, params) in [
            ("Inspector.enable", json!({})),
            ("Page.enable", json!({})),
            ("Page.setLifecycleEventsEnabled", json!({ "enabled": true })),
            ("Runtime.enable", json!({})),
            ("Log.enable", json!({})),
            ("Network.enable", json!({})),
            (
                "Target.setAutoAttach",
                json!({
                    "autoAttach": true,
                    "waitForDebuggerOnStart": true,
                    "flatten": true,
                    "filter": [{ "type": "worker" }],
                }),
            ),
            (
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": PAGE_SCRIPT, "runImmediately": true }),
            ),
            // Let every tab act as the focused one, so visits don't take the focus from each other...
            ("Emulation.setFocusEmulationEnabled", json!({ "enabled": true })),
            // Chrome ignores `TZ` on Windows...
            ("Emulation.setTimezoneOverride", json!({ "timezoneId": "UTC" })),
            ("Emulation.setEmulatedMedia", color_scheme("light")),
        ]
        .into_iter()
        .chain(visit.emulation())
        {
            self.notify(Some(session), method, &params);
        }
        self.notify(Some(session), "Runtime.runIfWaitingForDebugger", &json!({}));
        visit.tab_opened(session, target);
    }

    fn attach_worker(&self, tab: &str, params: &Value) {
        let Some(session) = params["sessionId"].as_str() else {
            return;
        };

        let mut connection = self.connection();
        if let Some(visit) = connection.sessions.get(tab).cloned() {
            visit.worker_started(tab, session);
            connection.sessions.insert(session.to_owned(), visit);
        }
        drop(connection);

        for method in ["Runtime.enable", "Network.enable", "Runtime.runIfWaitingForDebugger"] {
            self.notify(Some(session), method, &json!({}));
        }
    }

    fn start_worker(&self, session: &str, visit: &Visit) {
        // Chrome ignores the offline command until it has enabled the worker's network...
        if let Ok(enabled) = self.send(Some(session), "Network.enable", &json!({})) {
            let _ = enabled.receiver.blocking_recv();
        }
        if visit.is_offline() {
            self.notify(Some(session), "Network.emulateNetworkConditions", &network(true));
        }
        for (method, params) in visit.emulation() {
            self.notify(Some(session), method, &params);
        }
        self.notify(Some(session), "Runtime.runIfWaitingForDebugger", &json!({}));
    }

    fn detach(&self, params: &Value) {
        let Some(session) = params["sessionId"].as_str() else {
            return;
        };

        let mut connection = self.connection();
        if let Some(visit) = connection.sessions.remove(session) {
            for worker in visit.closed(session) {
                connection.sessions.remove(&worker);
            }
        }
        drop(connection);
        self.fail_commands(session, TAB_CLOSED);
    }

    fn fail_commands(&self, session: &str, failure: &str) {
        let unanswered: Vec<_> = self
            .connection()
            .replies
            .extract_if(|_, reply| reply.session.as_deref() == Some(session))
            .collect();

        for (_, reply) in unanswered {
            let _ = reply.sender.send(Err(failure.to_owned()));
        }
    }
}

#[cfg(unix)]
const RUN: &str = r#"exec "$@" 3<&0 4>&1 </dev/null >/dev/null 2>"$0""#;

/// Run Chrome with a window, and kill it once the tests end.
///
/// On macOS, Chrome with a window can crash or stay open when its pipes close.
#[cfg(unix)]
const RUN_AND_KILL: &str = r#"
exec 3<&0 4>&1 5<&2 </dev/null >/dev/null 2>"$0"
"$@" 5<&- &
exec 3<&- 4>&-
read -r _ <&5
kill -9 $!
"#;

#[cfg(unix)]
fn piped_command(
    chrome: &Executable,
    log: &Path,
    alive: &PipeReader,
    input: &PipeReader,
    output: &PipeWriter,
) -> std::io::Result<Command> {
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", if chrome.is_headless() { RUN } else { RUN_AND_KILL }])
        .args([log, &chrome.path])
        .stdin(input.try_clone()?)
        .stdout(output.try_clone()?)
        .stderr(alive.try_clone()?);

    Ok(command)
}

#[cfg(windows)]
fn piped_command(
    chrome: &Executable,
    log: &Path,
    _: &PipeReader,
    input: &PipeReader,
    output: &PipeWriter,
) -> std::io::Result<Command> {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    use std::process::Stdio;

    const HANDLE_FLAG_INHERIT: u32 = 1;

    unsafe extern "system" {
        fn SetHandleInformation(handle: RawHandle, mask: u32, flags: u32) -> i32;
    }

    // Only one Chrome starts at a time, so none inherits the handles of another...
    let inherited = |handle: RawHandle| {
        // SAFETY: the caller borrows the pipe that owns the handle, so the handle is open...
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(std::io::Error::last_os_error());
        }

        Ok(handle.addr())
    };

    let mut command = Command::new(&chrome.path);
    command
        .arg(format!(
            "--remote-debugging-io-pipes={},{}",
            inherited(input.as_raw_handle())?,
            inherited(output.as_raw_handle())?
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(File::create(log)?);

    Ok(command)
}

fn new_profile(directory: &Path, slot: usize) -> std::io::Result<(PathBuf, File)> {
    let prefix = format!("profile-{slot}-");
    for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        if !entry.file_name().to_string_lossy().starts_with(&prefix) {
            continue;
        }

        match File::open(entry.path().join("laravel.lock")) {
            Ok(lock) if lock.try_lock().is_ok() => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => continue,
        }
        let _ = std::fs::remove_dir_all(entry.path());
    }

    let profile = directory.join(format!("{prefix}{}", getrandom::u64()?));
    std::fs::create_dir(&profile)?;
    let lock = File::create_new(profile.join("laravel.lock"))?;
    lock.try_lock()?;

    Ok((profile, lock))
}

fn environment_arguments() -> Vec<String> {
    let mut arguments = Vec::new();
    if has_little_shared_memory() {
        arguments.push("--disable-dev-shm-usage".to_owned());
    }

    let configured = std::env::var("BROWSER_ARGS").unwrap_or_default();
    arguments.extend(configured.split_whitespace().map(str::to_owned));

    arguments
}

/// Whether tabs could fill `/dev/shm` and crash, as in a Docker container, where it has 64 MB.
fn has_little_shared_memory() -> bool {
    let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else {
        return false;
    };

    mounts
        .lines()
        .find(|mount| mount.split(' ').nth(1) == Some("/dev/shm"))
        .is_none_or(|mount| {
            mount
                .split([' ', ','])
                .find_map(|option| option.strip_prefix("size=")?.strip_suffix('k')?.parse::<u64>().ok())
                .is_some_and(|size| size < SHARED_MEMORY_MINIMUM_KB)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_cleanup_waits_for_chrome_to_exit() {
        let directory = tempfile::tempdir().unwrap();
        let (first, lock) = new_profile(directory.path(), 1).unwrap();
        let (second, _second_lock) = new_profile(directory.path(), 1).unwrap();

        assert!(first.is_dir());
        assert_ne!(first, second);

        drop(lock);
        new_profile(directory.path(), 1).unwrap();

        assert!(!first.exists());
        assert!(second.is_dir());
    }
}
