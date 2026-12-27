use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::chrome::{Chrome, Failure, TAB_CLOSED, TAB_CRASHED, is_unanswered, network};
use super::device::Device;
use super::executable::Executable;
use super::keyboard::{self, Key};
use super::visit::{Dialog, Tab, Visit, thrown};

const LOAD_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_TIME: Duration = Duration::from_millis(500);
const BLOCKED: &str = "dialog is blocking the page";
const VIEWPORT: (u32, u32) = (1280, 720);
const DRAG_STEPS: u32 = 10;

#[derive(Debug)]
pub(super) struct Driver {
    chrome: Arc<Chrome>,
    visit: Arc<Visit>,
    context: String,
    held: Mutex<Vec<Key>>,
}

impl Driver {
    pub(super) async fn launch(slot: usize, executable: &Executable, proxy: SocketAddr) -> Result<Self, Failure> {
        let chrome = Chrome::of_slot(slot, executable)?;

        let opened = Self::open_context(&chrome, executable, proxy).await;
        if opened.is_err() {
            chrome.close();
        }

        opened
    }

    async fn open_context(chrome: &Arc<Chrome>, executable: &Executable, proxy: SocketAddr) -> Result<Self, Failure> {
        let version = chrome.call(None, "Browser.getVersion", &json!({})).await?;
        executable.check_version(&version["product"])?;

        let proxy = json!({ "proxyServer": format!("socks5://{proxy}"), "proxyBypassList": "<-loopback>" });
        let created = chrome.call(None, "Target.createBrowserContext", &proxy).await?;
        let context = created["browserContextId"].as_str().unwrap_or_default().to_owned();
        let visit = Arc::new(Visit::default());
        chrome.add_visit(&context, Arc::clone(&visit));
        let driver = Self {
            chrome: Arc::clone(chrome),
            visit,
            context,
            held: Mutex::default(),
        };

        driver
            .browser("Browser.setDownloadBehavior", json!({ "behavior": "deny" }))
            .await?;
        driver
            .browser("Target.createTarget", json!({ "url": "about:blank" }))
            .await?;
        let tab = driver.tab()?;
        tokio::time::timeout(LOAD_TIMEOUT, driver.wait_for_load(&tab.session, ""))
            .await
            .map_err(|_| format!("the first tab didn't load within {LOAD_TIMEOUT:?}"))??;

        // The reply comes once the tab reports its console, so no message of the first page is missed...
        driver.call(&tab, "Runtime.enable", &json!({})).await?;
        if !executable.is_headless() {
            driver.resize(VIEWPORT.0, VIEWPORT.1).await?;
        }

        Ok(driver)
    }

    pub(super) async fn grant_clipboard(&self, origin: &str) -> Result<(), Failure> {
        for name in ["clipboard-read", "clipboard-write"] {
            let granted = json!({ "origin": origin, "permission": { "name": name }, "setting": "granted" });
            self.browser("Browser.setPermission", granted).await?;
        }

        Ok(())
    }

    pub(super) async fn grant_geolocation(&self) -> Result<(), Failure> {
        let granted = json!({ "permission": { "name": "geolocation" }, "setting": "granted" });

        self.browser("Browser.setPermission", granted).await.map(drop)
    }

    fn tab(&self) -> Result<Tab, Failure> {
        match self.visit.current() {
            _ if self.chrome.has_quit() => Err(self.chrome.quit()),
            Some(tab) if tab.has_crashed => Err(TAB_CRASHED.to_owned()),
            Some(tab) => Ok(tab),
            None => Err("every tab of this visit is closed".to_owned()),
        }
    }

    async fn browser(&self, method: &'static str, mut params: Value) -> Result<Value, Failure> {
        params["browserContextId"] = self.context.as_str().into();

        self.chrome.call(None, method, &params).await
    }

    async fn call(&self, tab: &Tab, method: &'static str, params: &Value) -> Result<Value, Failure> {
        if let Some(dialog) = &tab.dialog {
            return Err(blocked_by(dialog));
        }

        tokio::select! {
            biased;
            reply = self.chrome.call(Some(&tab.session), method, params) => reply,
            dialog = self.dialog_opened(&tab.session) => Err(blocked_by(&dialog)),
        }
    }

    async fn dialog_opened(&self, session: &str) -> Dialog {
        self.visit
            .wait_for(session, |tab| tab.and_then(|tab| tab.dialog.clone()))
            .await
    }

    async fn changed(&self, change: impl Future<Output = Result<Value, Failure>>) -> Result<Value, Failure> {
        if let Some(dialog) = self.dialog() {
            return Err(blocked_by(&dialog));
        }

        match change.await {
            Err(failure) if is_blocked(&failure) => Ok(Value::Null),
            result => result,
        }
    }

    async fn input(&self, tab: &Tab, events: &[(&'static str, Value)]) -> Result<(), Failure> {
        if let Some(dialog) = &tab.dialog {
            return Err(blocked_by(dialog));
        }

        let replies = events
            .iter()
            .map(|(method, params)| self.chrome.send(Some(&tab.session), method, params))
            .collect::<Result<Vec<_>, _>>()?;
        let handled = async {
            for reply in replies {
                reply.receive().await?;
            }

            Ok(())
        };

        tokio::select! {
            biased;
            handled = handled => match handled {
                Err(failure) if failure == TAB_CLOSED => Ok(()),
                handled => handled,
            },
            _ = self.dialog_opened(&tab.session) => Ok(()),
        }
    }

    pub(super) async fn open(&self, url: &str) -> Result<(), Failure> {
        self.load("Page.navigate", &json!({ "url": url })).await
    }

    pub(super) async fn reload(&self) -> Result<(), Failure> {
        self.load("Page.reload", &json!({})).await
    }

    async fn load(&self, method: &'static str, params: &Value) -> Result<(), Failure> {
        let tab = self.tab()?;
        let loaded = async {
            let reply = self.call(&tab, method, params).await?;
            if let Some(error) = reply["errorText"].as_str() {
                return Err(format!("the page couldn't open: {error}"));
            }

            // Going to a fragment of the same page loads nothing...
            if reply["frameId"].is_string() && reply["loaderId"].is_null() {
                return Ok(());
            }

            self.wait_for_load(&tab.session, &tab.document).await
        };

        // The page is what's late, even when the command's own time is up too...
        let loaded = tokio::select! {
            biased;
            () = tokio::time::sleep(LOAD_TIMEOUT) => {
                // A tab that waits for a page can't answer the failure's report...
                self.chrome.notify(Some(&tab.session), "Page.stopLoading", &json!({}));

                Err(format!("the page didn't load within {LOAD_TIMEOUT:?}"))
            }
            loaded = loaded => loaded,
        };
        loaded?;

        // A page that can't answer yet, such as one behind a dialog, fails the next step instead...
        let _ = self.page("ready", &json!([])).await;

        Ok(())
    }

    async fn wait_for_load(&self, session: &str, before: &str) -> Result<(), Failure> {
        self.visit
            .wait_for(session, |tab| match tab {
                Some(tab) if tab.dialog.is_none() && !tab.has_crashed => {
                    (tab.document != before && tab.is_loaded()).then_some(())
                }
                _ => Some(()),
            })
            .await;

        self.tab().map(drop)
    }

    pub(super) fn expect_idle(&self, since: Instant) -> Result<(), Failure> {
        let tab = self.tab()?;
        if let Some(request) = tab.requests.values().next() {
            return Err(format!(
                "expected the network to be idle, but `{}` hasn't finished",
                request.url
            ));
        }
        if tab.requested_at.map_or(since, |at| at.max(since)).elapsed() < IDLE_TIME {
            return Err("expected the network to be idle, but the page keeps sending requests".to_owned());
        }

        Ok(())
    }

    pub(super) fn is_offline(&self) -> bool {
        self.visit.is_offline()
    }

    pub(super) fn dialog(&self) -> Option<Dialog> {
        self.visit.current()?.dialog
    }

    pub(super) async fn answer_dialog(&self, accept: bool, text: Option<&str>) -> Result<(), Failure> {
        let tab = self.tab()?;
        let mut answer = json!({ "accept": accept });
        if let Some(text) = text {
            answer["promptText"] = text.into();
        }

        self.chrome
            .call(Some(&tab.session), "Page.handleJavaScriptDialog", &answer)
            .await
            .map(drop)
    }

    pub(super) fn current_tab(&self) -> Result<String, Failure> {
        self.tab().map(|tab| tab.id)
    }

    pub(super) fn tabs(&self) -> Vec<String> {
        self.visit.tabs()
    }

    pub(super) async fn switch_tab(&self, id: &str) -> Result<(), Failure> {
        self.visit.switch_to(id);

        self.chrome
            .call(Some(&self.tab()?.session), "Page.bringToFront", &json!({}))
            .await
            .map(drop)
    }

    pub(super) async fn resize(&self, width: u32, height: u32) -> Result<(), Failure> {
        let tab = self.tab()?;
        let mut size = self
            .visit
            .size()
            .unwrap_or_else(|| json!({ "deviceScaleFactor": 0, "mobile": false }));
        size["width"] = width.into();
        size["height"] = height.into();
        self.call(&tab, "Emulation.setDeviceMetricsOverride", &size).await?;
        self.visit.set_size(size);

        // The page reads `outerWidth` and `outerHeight` from the window...
        let window = self
            .chrome
            .call(None, "Browser.getWindowForTarget", &json!({ "targetId": tab.id }))
            .await?;
        let size = json!({ "windowId": window["windowId"], "width": width, "height": height });

        // A maximized window refuses the size, but the page has it already...
        let _ = self.chrome.call(None, "Browser.setContentsSize", &size).await;

        Ok(())
    }

    pub(super) async fn become_device(&self, device: Device) -> Result<(), Failure> {
        self.visit.set_size(device.screen());
        let (width, height) = device.size();
        self.resize(width, height).await?;

        if device.has_touch() {
            self.emulate(
                "Emulation.setTouchEmulationEnabled",
                json!({ "enabled": true, "maxTouchPoints": 5 }),
            )
            .await?;
        }

        Ok(())
    }

    pub(super) async fn emulate(&self, method: &'static str, params: Value) -> Result<(), Failure> {
        self.call(&self.tab()?, method, &params)
            .await
            .map_err(|failure| format!("{failure}: `{params}`"))?;
        self.visit.add_emulation(method, params);

        Ok(())
    }

    pub(super) async fn set_offline(&self, is_offline: bool) -> Result<(), Failure> {
        self.visit.set_offline(is_offline);

        for session in self.chrome.sessions_of(&self.visit) {
            let params = network(is_offline);
            tokio::select! {
                biased;
                set = self.chrome.call(Some(&session), "Network.emulateNetworkConditions", &params) => match set {
                    Err(failure) if failure == TAB_CLOSED => {}
                    set => set.map(drop)?,
                },
                _ = self.dialog_opened(&session) => {}
            }
        }

        Ok(())
    }

    pub(super) async fn set_cookie(
        &self,
        name: &str,
        value: &str,
        url: &str,
        domain: Option<&str>,
    ) -> Result<(), Failure> {
        let mut cookie = json!({ "name": name, "value": value, "url": url, "path": "/" });
        if let Some(domain) = domain {
            cookie["domain"] = domain.into();
        }

        self.browser("Storage.setCookies", json!({ "cookies": [cookie] }))
            .await
            .map(drop)
    }

    pub(super) async fn click(&self, element: &str, button: &str) -> Result<(), Failure> {
        let point = self.aim(element).await?;

        self.click_point(element, point, button).await
    }

    pub(super) async fn double_click(&self, element: &str) -> Result<(), Failure> {
        let point = self.aim(element).await?;
        let [mut pressed, mut released] = ["mousePressed", "mouseReleased"].map(|kind| self.mouse(kind, point, "left"));
        pressed.1["clickCount"] = 2.into();
        released.1["clickCount"] = 2.into();

        self.click_point(element, point, "left").await?;
        self.input(&self.tab()?, &[pressed, released]).await
    }

    pub(super) async fn click_at(&self, element: &str, x: u32, y: u32) -> Result<(), Failure> {
        let point = self.page("aim", &json!([element, [x, y]])).await?;

        self.click_point(element, coordinates(&point), "left").await
    }

    async fn click_point(&self, element: &str, point: (f64, f64), button: &str) -> Result<(), Failure> {
        let tab = self.tab()?;
        self.input(&tab, &[self.mouse("mouseMoved", point, "none")]).await?;
        self.page("holds", &json!([element, [point.0, point.1]])).await?;

        self.input(
            &tab,
            &[
                self.mouse("mousePressed", point, button),
                self.mouse("mouseReleased", point, button),
            ],
        )
        .await
    }

    pub(super) async fn hover(&self, element: &str) -> Result<(), Failure> {
        let point = self.aim(element).await?;

        self.input(&self.tab()?, &[self.mouse("mouseMoved", point, "none")])
            .await
    }

    async fn aim(&self, element: &str) -> Result<(f64, f64), Failure> {
        let point = self.page("aim", &json!([element])).await?;

        Ok(coordinates(&point))
    }

    fn mouse(&self, kind: &str, (x, y): (f64, f64), button: &str) -> (&'static str, Value) {
        let event = json!({
            "type": kind,
            "x": x,
            "y": y,
            "button": button,
            "modifiers": self.modifiers(),
            "clickCount": i32::from(kind != "mouseMoved"),
        });

        ("Input.dispatchMouseEvent", event)
    }

    pub(super) async fn drag(&self, from: &str, to: &str) -> Result<(), Failure> {
        let start = self.aim(from).await?;
        let tab = self.tab()?;
        self.input(
            &tab,
            &[
                self.mouse("mouseMoved", start, "none"),
                self.mouse("mousePressed", start, "left"),
            ],
        )
        .await?;

        let end = self.aim(to).await?;
        for step in 1..=DRAG_STEPS {
            let part = f64::from(step) / f64::from(DRAG_STEPS);
            let point = (start.0 + (end.0 - start.0) * part, start.1 + (end.1 - start.1) * part);
            self.input(&tab, &[self.mouse("mouseMoved", point, "left")]).await?;
        }

        self.input(
            &tab,
            &[
                self.mouse("mouseMoved", end, "left"),
                self.mouse("mouseReleased", end, "left"),
            ],
        )
        .await
    }

    pub(super) async fn insert(&self, text: &str) -> Result<(), Failure> {
        self.input(&self.tab()?, &[("Input.insertText", json!({ "text": text }))])
            .await
    }

    pub(super) async fn press(&self, key: &str) -> Result<(), Failure> {
        self.input(&self.tab()?, &keyboard::press(key, self.modifiers())?).await
    }

    fn held(&self) -> MutexGuard<'_, Vec<Key>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn modifiers(&self) -> u8 {
        self.held().iter().fold(0, |modifiers, key| modifiers | key.modifier())
    }

    pub(super) async fn hold(&self, name: &str) -> Result<(), Failure> {
        let modifiers = self.modifiers();
        let key = keyboard::hold(name, modifiers)?;
        self.input(&self.tab()?, &[key.event("keyDown", modifiers | key.modifier())])
            .await?;
        self.held().push(key);

        Ok(())
    }

    pub(super) async fn release(&self) -> Result<(), Failure> {
        let released = self.held().pop();

        match released {
            Some(key) if self.dialog().is_none() => {
                self.input(&self.tab()?, &[key.event("keyUp", self.modifiers())]).await
            }
            _ => Ok(()),
        }
    }

    pub(super) async fn locate(&self, args: &Value) -> Result<Option<String>, Failure> {
        let element = self.changed(self.page("locate", args)).await?;

        Ok(element.as_str().map(str::to_owned))
    }

    pub(super) async fn select(&self, element: &str, options: &[String]) -> Result<(), Failure> {
        self.changed(self.page("select", &json!([element, options])))
            .await
            .map(drop)
    }

    pub(super) async fn fill(&self, element: &str, value: &str) -> Result<(), Failure> {
        let rest = self.changed(self.page("setValue", &json!([element, value]))).await?;

        match rest.as_str() {
            Some(text) => self.insert(text).await,
            None => Ok(()),
        }
    }

    pub(super) async fn set_checked(&self, element: &str, checked: bool) -> Result<(), Failure> {
        if self.page("isChecked", &json!([element])).await? == Value::Bool(checked) {
            return Ok(());
        }

        self.click(element, "left").await
    }

    pub(super) async fn upload(&self, element: &str, paths: &[String]) -> Result<(), Failure> {
        let files = json!({ "files": paths, "objectId": self.handle(element).await? });

        self.changed(self.call(&self.tab()?, "DOM.setFileInputFiles", &files))
            .await
            .map(drop)
    }

    pub(super) fn javascript_errors(&self) -> Vec<String> {
        self.visit.errors()
    }

    pub(super) fn console_messages(&self) -> Vec<String> {
        self.visit.console()
    }

    pub(super) async fn screenshot(&self, path: &Path) -> Result<(), Failure> {
        let tab = self.tab()?;
        let page = self.call(&tab, "Page.getLayoutMetrics", &json!({})).await?;
        let mut clip = page["cssContentSize"].clone();
        clip["scale"] = 1.into();
        let shot = self
            .call(
                &tab,
                "Page.captureScreenshot",
                &json!({ "captureBeyondViewport": true, "clip": clip }),
            )
            .await?;

        let png = base64::engine::general_purpose::STANDARD
            .decode(shot["data"].as_str().unwrap_or_default())
            .map_err(|error| format!("the screenshot isn't valid base64: {error}"))?;

        std::fs::write(path, png)
            .map_err(|error| format!("the screenshot `{}` couldn't be written: {error}", path.display()))
    }

    pub(super) async fn page(&self, operation: &str, args: &Value) -> Result<Value, Failure> {
        let script = format!("window.__laravelBrowser.run({}, {args})", Value::from(operation));
        let reply = loop {
            match self.eval(&script).await {
                Err(failure) if failure == TAB_CLOSED => {}
                reply => break reply?,
            }
        };

        match reply.get("ok") {
            Some(value) => Ok(value.clone()),
            None => Err(reply["fail"].as_str().unwrap_or("the page gave no reason").to_owned()),
        }
    }

    pub(super) async fn has_history(&self, delta: i32) -> Result<bool, Failure> {
        let history = self.call(&self.tab()?, "Page.getNavigationHistory", &json!({})).await?;
        let index = history["currentIndex"].as_i64().unwrap_or_default() + i64::from(delta);
        let entries = history["entries"].as_array().map_or(0, Vec::len);

        Ok(usize::try_from(index).is_ok_and(|index| index < entries))
    }

    pub(super) fn has_dropped_navigation_since(&self, since: f64) -> bool {
        self.visit
            .current()
            .and_then(|tab| tab.dropped_at)
            .is_some_and(|dropped_at| dropped_at >= since)
    }

    pub(super) async fn execute(&self, source: &str) -> Result<(), Failure> {
        match self.changed(self.run(source, false)).await {
            Err(failure) if failure == TAB_CLOSED => Ok(()),
            result => result.map(drop),
        }
    }

    pub(super) async fn script(&self, source: &str) -> Result<Value, Failure> {
        let result = self.run(source, true).await?;

        Ok(result["value"].clone())
    }

    async fn run(&self, source: &str, by_value: bool) -> Result<Value, Failure> {
        let source = source.trim();
        if source == "return" || source.starts_with("return ") {
            return self
                .evaluate(&format!("(async () => {{ {source}\n}})()"), by_value)
                .await;
        }

        let expression = format!(
            "(async () => {{
                try {{
                    const value = ({}\n);
                    return await (typeof value === 'function' ? value() : value);
                }} catch (error) {{
                    throw String(error).startsWith('SyntaxError') ? new Error(String(error)) : error;
                }}
            }})()",
            source.trim_end_matches(';')
        );

        match self.evaluate(&expression, by_value).await {
            Err(failure) if failure.starts_with("the script failed: SyntaxError") => {
                self.evaluate(&format!("{{ {source}\n}}"), by_value).await
            }
            result => result,
        }
    }

    pub(super) async fn eval(&self, script: &str) -> Result<Value, Failure> {
        let result = self.evaluate(script, true).await?;

        Ok(result["value"].clone())
    }

    async fn handle(&self, element: &str) -> Result<Value, Failure> {
        self.page("hold", &json!([element])).await?;
        let held = self.evaluate("window.__laravelBrowser.held", false).await?;

        Ok(held["objectId"].clone())
    }

    async fn evaluate(&self, script: &str, by_value: bool) -> Result<Value, Failure> {
        let tab = self.tab()?;
        let params = json!({
            "expression": script,
            "awaitPromise": true,
            "returnByValue": by_value,
            "userGesture": true,
        });

        let reply = self.call(&tab, "Runtime.evaluate", &params).await?;
        if !reply["exceptionDetails"].is_null() {
            return Err(format!("the script failed: {}", thrown(&reply["exceptionDetails"])));
        }

        Ok(reply["result"].clone())
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.chrome.remove_visit(&self.context);
    }
}

pub(super) fn is_stuck(failure: &str) -> bool {
    is_unanswered(failure) || is_blocked(failure)
}

fn is_blocked(failure: &str) -> bool {
    failure.starts_with("a JavaScript ") && failure.contains(BLOCKED)
}

fn blocked_by(dialog: &Dialog) -> Failure {
    format!(
        "a JavaScript {} {BLOCKED}: {:?}. Answer it with `accept_dialog()` or `dismiss_dialog()`, or `accept_prompt(text)` for a prompt",
        dialog.kind, dialog.message
    )
}

fn coordinates(point: &Value) -> (f64, f64) {
    (
        point[0].as_f64().unwrap_or_default(),
        point[1].as_f64().unwrap_or_default(),
    )
}
