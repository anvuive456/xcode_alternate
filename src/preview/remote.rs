//! Talks to the helper process that hosts a preview outside the IDE.

use super::{Appearance, Artifact, Chrome, HostEvent};
use anyhow::{Context as _, Result};
use futures::channel::mpsc::UnboundedSender;
use gpui_kit::{Bounds, Pixels, Size, Window, px};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    ffi::{c_char, c_void},
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
};

type Placement = (Bounds<Pixels>, Size<Pixels>, Appearance, Chrome);
/// Measured content sizes by layout direction, filled by the reader thread.
type Fitted = Arc<Mutex<Vec<(bool, Size<Pixels>)>>>;

pub struct RemotePreview {
    stdin: RefCell<ChildStdin>,
    child: Arc<Mutex<Child>>,
    placed: RefCell<Vec<Option<Placement>>>,
    fitted: Fitted,
    requested: RefCell<Vec<bool>>,
    selecting: Cell<bool>,
    _artifact: Artifact,
}

impl RemotePreview {
    pub fn launch(artifact: Artifact, events: UnboundedSender<HostEvent>) -> Result<Self> {
        let executable = artifact
            .app
            .clone()
            .context("The preview host bundle is missing")?;
        let mut child = Command::new(&executable)
            .arg(&artifact.library)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("Could not start {}", executable.display()))?;
        let stdin = child.stdin.take().context("No stdin for the preview host")?;
        let stdout = child.stdout.take().context("No stdout for the preview host")?;
        let stderr = child.stderr.take().context("No stderr for the preview host")?;
        let child = Arc::new(Mutex::new(child));
        let fitted: Fitted = Arc::default();

        let log = events.clone();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = log.unbounded_send(HostEvent::Log(line));
            }
        });
        let (watch, sizes) = (child.clone(), fitted.clone());
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let event = match message["event"].as_str() {
                    Some("ready") => HostEvent::Ready,
                    Some("shown") => HostEvent::Shown,
                    Some("fitted") => {
                        let size = Size {
                            width: px(message["w"].as_f64().unwrap_or(1.).max(1.) as f32),
                            height: px(message["h"].as_f64().unwrap_or(1.).max(1.) as f32),
                        };
                        let rtl = message["rtl"].as_bool().unwrap_or(false);
                        if let Ok(mut sizes) = sizes.lock() {
                            sizes.retain(|(direction, _)| *direction != rtl);
                            sizes.push((rtl, size));
                        }
                        HostEvent::Fitted
                    }
                    Some("selected") => {
                        HostEvent::Selected(message["text"].as_str().unwrap_or_default().into())
                    }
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
            // Stdout closes when the process ends.
            let status = watch.lock().ok().and_then(|mut child| child.wait().ok());
            let description = match status {
                Some(status) => describe_exit(status),
                None => "Preview process ended".into(),
            };
            let _ = events.unbounded_send(HostEvent::Exited(description));
        });

        Ok(Self {
            stdin: RefCell::new(stdin),
            child,
            placed: RefCell::default(),
            fitted,
            requested: RefCell::default(),
            selecting: Cell::new(false),
            _artifact: artifact,
        })
    }

    fn send(&self, message: Value) {
        let mut stdin = self.stdin.borrow_mut();
        let _ = writeln!(stdin, "{message}");
        let _ = stdin.flush();
    }

    pub fn mount(
        &self,
        slot: usize,
        frame: Bounds<Pixels>,
        logical: Size<Pixels>,
        appearance: Appearance,
        chrome: Chrome,
        window: &Window,
    ) {
        let mut placed = self.placed.borrow_mut();
        if placed.len() <= slot {
            placed.resize(slot + 1, None);
        }
        let placement = (frame, logical, appearance, chrome);
        if placed[slot] == Some(placement) {
            return;
        }
        let Some(window_number) = window_number(window) else {
            return;
        };
        let points = |value: Pixels| f64::from(f32::from(value));
        self.send(json!({
            "cmd": "show",
            "slot": slot,
            "window": window_number,
            "x": points(frame.origin.x),
            "y": points(frame.origin.y),
            "w": points(frame.size.width),
            "h": points(frame.size.height),
            "lw": points(logical.width),
            "lh": points(logical.height),
            "dark": appearance.dark,
            "rtl": appearance.right_to_left,
            "corner": chrome.values()[0],
            "top": chrome.values()[1],
            "left": chrome.values()[2],
            "bottom": chrome.values()[3],
            "right": chrome.values()[4],
            "iw": chrome.values()[5],
            "ih": chrome.values()[6],
            "status": chrome.status_bar,
            "home": chrome.home_indicator,
        }));
        placed[slot] = Some(placement);
    }

    pub fn retain(&self, count: usize) {
        let mut placed = self.placed.borrow_mut();
        for slot in count..placed.len() {
            if placed[slot].take().is_some() {
                self.send(json!({"cmd": "hide", "slot": slot}));
            }
        }
    }

    pub fn reset(&self) {
        self.send(json!({"cmd": "reset"}));
    }

    pub fn fitting_size(&self, right_to_left: bool, limit: Size<Pixels>) -> Option<Size<Pixels>> {
        if let Some((_, size)) = self
            .fitted
            .lock()
            .ok()?
            .iter()
            .find(|(direction, _)| *direction == right_to_left)
        {
            return Some(*size);
        }
        let mut requested = self.requested.borrow_mut();
        if !requested.contains(&right_to_left) {
            requested.push(right_to_left);
            self.send(json!({
                "cmd": "fit",
                "rtl": right_to_left,
                "mw": f32::from(limit.width),
                "mh": f32::from(limit.height),
            }));
        }
        None
    }

    pub fn set_select_mode(&self, enabled: bool) {
        if self.selecting.replace(enabled) != enabled {
            self.send(json!({"cmd": "select", "enabled": enabled}));
        }
    }
}

impl Drop for RemotePreview {
    fn drop(&mut self) {
        self.send(json!({"cmd": "quit"}));
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
        }
    }
}

fn describe_exit(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    if let Some(signal) = status.signal() {
        let name = match signal {
            libc::SIGSEGV => "SIGSEGV, invalid memory access",
            libc::SIGBUS => "SIGBUS, invalid memory access",
            libc::SIGILL => "SIGILL, a Swift runtime trap such as a failed precondition or force unwrap",
            libc::SIGTRAP => "SIGTRAP, a Swift runtime trap such as a failed precondition or force unwrap",
            libc::SIGABRT => "SIGABRT, the process aborted",
            libc::SIGKILL => "SIGKILL",
            libc::SIGTERM => "SIGTERM",
            _ => "signal",
        };
        format!("Preview process crashed ({name}, signal {signal})")
    } else {
        match status.code() {
            Some(0) => "Preview process exited".into(),
            Some(code) => format!("Preview process exited with status {code}"),
            None => "Preview process ended".into(),
        }
    }
}

#[link(name = "objc")]
unsafe extern "C" {
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
}

/// The window server number of the window that owns GPUI's NSView.
pub(super) fn window_number(window: &Window) -> Option<isize> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    type SendId = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
    type SendInteger = unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize;
    // objc_msgSend must be called through a pointer of the method's exact type.
    unsafe {
        let send_id: SendId = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let send_integer: SendInteger =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let ns_window = send_id(handle.ns_view.as_ptr(), sel_registerName(c"window".as_ptr()));
        if ns_window.is_null() {
            return None;
        }
        let number = send_integer(ns_window, sel_registerName(c"windowNumber".as_ptr()));
        (number > 0).then_some(number)
    }
}
