//! Talks to `AlternateSimBridge`, which streams a simulator screen into a panel
//! over the canvas and forwards input to the device.

use super::{Chrome, HostEvent, remote::window_number};
use anyhow::{Context as _, Result};
use futures::channel::mpsc::UnboundedSender;
use gpui_kit::{Bounds, Pixels, Size, Window};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
};

pub struct SimulatorScreen {
    udid: String,
    stdin: RefCell<ChildStdin>,
    child: Arc<Mutex<Child>>,
    size: Arc<Mutex<Option<(f32, f32)>>>,
    placed: RefCell<Option<(Bounds<Pixels>, f32)>>,
}

impl SimulatorScreen {
    pub fn launch(
        executable: &Path,
        udid: &str,
        events: UnboundedSender<HostEvent>,
    ) -> Result<Self> {
        let developer = Command::new("xcode-select")
            .arg("-p")
            .output()
            .ok()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| "/Applications/Xcode.app/Contents/Developer".into());
        let mut child = Command::new(executable)
            .args([udid, &developer])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("Could not start {}", executable.display()))?;
        let stdin = child.stdin.take().context("No stdin for the simulator bridge")?;
        let stdout = child.stdout.take().context("No stdout for the simulator bridge")?;
        let stderr = child.stderr.take().context("No stderr for the simulator bridge")?;
        let child = Arc::new(Mutex::new(child));
        let size: Arc<Mutex<Option<(f32, f32)>>> = Arc::default();

        let log = events.clone();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = log.unbounded_send(HostEvent::Log(line));
            }
        });
        let (watch, screen) = (child.clone(), size.clone());
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let measured = || {
                    let width = message["w"].as_f64().unwrap_or(0.) as f32;
                    let height = message["h"].as_f64().unwrap_or(0.) as f32;
                    (width > 0. && height > 0.).then_some((width, height))
                };
                let event = match message["event"].as_str() {
                    Some("ready") => {
                        *screen.lock().unwrap() = measured();
                        HostEvent::Ready
                    }
                    Some("resized") => {
                        *screen.lock().unwrap() = measured();
                        HostEvent::Fitted
                    }
                    Some("shown") => HostEvent::Shown,
                    Some("error") => HostEvent::Log(format!(
                        "error: {}",
                        message["message"].as_str().unwrap_or("unknown")
                    )),
                    _ => continue,
                };
                if events.unbounded_send(event).is_err() {
                    break;
                }
            }
            let status = watch.lock().ok().and_then(|mut child| child.wait().ok());
            let description = match status.and_then(|status| status.code()) {
                Some(0) => "Simulator screen closed".to_owned(),
                Some(code) => format!("Simulator screen bridge exited with status {code}"),
                None => "Simulator screen bridge stopped".to_owned(),
            };
            let _ = events.unbounded_send(HostEvent::Exited(description));
        });

        Ok(Self {
            udid: udid.to_owned(),
            stdin: RefCell::new(stdin),
            child,
            size,
            placed: RefCell::default(),
        })
    }

    pub fn udid(&self) -> &str {
        &self.udid
    }

    pub fn size(&self) -> Option<(f32, f32)> {
        *self.size.lock().ok()?
    }

    fn send(&self, message: Value) {
        let mut stdin = self.stdin.borrow_mut();
        let _ = writeln!(stdin, "{message}");
        let _ = stdin.flush();
    }

    /// Shows the screen at `frame`; `chrome.corner` is in `logical` points.
    pub fn mount(
        &self,
        _slot: usize,
        frame: Bounds<Pixels>,
        logical: Size<Pixels>,
        chrome: Chrome,
        window: &Window,
    ) {
        let scale = f32::from(frame.size.width) / f32::from(logical.width).max(1.);
        let corner = chrome.corner * scale;
        if *self.placed.borrow() == Some((frame, corner)) {
            return;
        }
        let Some(window_number) = window_number(window) else {
            return;
        };
        let points = |value: Pixels| f64::from(f32::from(value));
        self.send(json!({
            "cmd": "show",
            "window": window_number,
            "x": points(frame.origin.x),
            "y": points(frame.origin.y),
            "w": points(frame.size.width),
            "h": points(frame.size.height),
            "corner": corner,
        }));
        *self.placed.borrow_mut() = Some((frame, corner));
    }

    pub fn retain(&self, count: usize) {
        if count == 0 && self.placed.borrow_mut().take().is_some() {
            self.send(json!({"cmd": "hide"}));
        }
    }
}

impl Drop for SimulatorScreen {
    fn drop(&mut self) {
        self.send(json!({"cmd": "quit"}));
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
        }
    }
}
