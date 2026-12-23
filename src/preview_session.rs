//! Building and running a document's preview: destinations, the helper
//! process, iOS Simulator and selectable mode.

use crate::preview::{self, Destination, Host, HostEvent, simulator};
use crate::{DocumentEvent, Workspace};
use futures::{StreamExt, channel::mpsc};
use gpui_kit::{prelude::*, *};
use std::{
    fs,
    rc::{Rc, Weak},
};

const MAX_OUTPUT: usize = 256 * 1024;

impl Workspace {
    pub(crate) fn run(&mut self, cx: &mut Context<Self>) {
        if self.busy || !self.can_preview() {
            return;
        }
        self.preview_started = true;
        self.preview_paused = false;
        self.busy = true;
        self.build_failed = false;
        self.crashed = None;
        self.build_output = "Building SwiftUI preview…".into();
        let source = self.editor.read(cx).value();
        let overrides = self
            .project
            .upgrade()
            .map(|project| project.read(cx).unsaved_buffers(cx.entity_id(), cx))
            .unwrap_or_default();
        let request = preview::Request {
            source: source.to_string(),
            file: self.path.clone(),
            index: self.preview_index,
            overrides,
            destination: self.destination.clone(),
        };
        let launch = simulator::Launch {
            dark: self.dark,
            content_size: self.content_size,
            layout: self.current_layout(),
        };
        let index = self.preview_index;
        let generation = self.preview_generation;
        let destination = self.destination.clone();
        let task = cx.background_spawn(async move {
            let mut build = preview::build(&request);
            // Code that cannot build for Mac Catalyst moves to a simulator.
            if request.destination == Destination::IosCanvas
                && build.artifact.is_err()
                && preview::needs_simulator(&build.output)
            {
                return (build, None, default_simulator());
            }
            let mut launched = None;
            if let (Destination::Simulator { udid, .. }, Ok(artifact)) =
                (&request.destination, &build.artifact)
            {
                let started = std::time::Instant::now();
                launched = Some(
                    simulator::present(
                        udid,
                        &artifact.library,
                        &artifact.support,
                        artifact.resources.as_deref(),
                        &launch,
                        artifact.directory(),
                        &mut build.output,
                    )
                    .and_then(|()| {
                        build.output.push_str(&format!(
                            "Swapped into the preview app in {:.2}s.\n",
                            started.elapsed().as_secs_f64()
                        ));
                        preview::bridge_executable(&mut build.output)
                    }),
                );
            }
            (build, launched, None)
        });
        cx.spawn(async move |this, cx| {
            let (build, launched, fallback) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                if generation != this.preview_generation {
                    if !this.preview_paused {
                        // The preview, destination or dependencies changed mid-build.
                        this.run(cx);
                        return;
                    }
                    this.build_output =
                        "Build result skipped because the preview was paused.".into();
                    cx.notify();
                    return;
                }
                if !this.can_preview()
                    || this.editor.read(cx).value() != source
                    || this.preview_index != index
                    || this.destination != destination
                {
                    this.build_output = "Source changed during build.".into();
                    this.schedule_preview_refresh(cx);
                    cx.notify();
                    return;
                }
                this.attempted_preview = Some((source, index));
                // iOS targets start in an iPhone frame, as in Xcode's canvas.
                if build.target.platform == preview::target::Platform::Ios
                    && !this.ios_frame_applied
                    && this.canvas.device == crate::canvas::Device::Automatic
                    && this.current_layout() == preview::Layout::Default
                {
                    this.canvas.device = crate::canvas::Device::Preset(0);
                }
                this.ios_frame_applied = true;
                this.target = Some(build.target);
                let mut output = build.output;
                if let Some(device) = fallback {
                    let note = format!(
                        "This code does not build for the iOS canvas (Mac Catalyst), so the preview runs on {} instead. Choose iOS (Canvas) in the destination menu to try again.\n",
                        device.name
                    );
                    output.push_str(&format!("\n{note}"));
                    this.build_output = output.into();
                    this.destination = Destination::Simulator {
                        udid: device.udid,
                        name: device.name,
                    };
                    this.fallback_note = Some(note);
                    this.clear_host();
                    this.attempted_preview = None;
                    this.run(cx);
                    return;
                }
                if let Some(note) = &this.fallback_note {
                    output.insert_str(0, note);
                }
                this.build_failed = true;
                match (build.artifact, launched) {
                    (Ok(_), Some(Ok(bridge))) => {
                        let name = destination.label();
                        output.push_str(&format!("Preview running on {name}.\n"));
                        this.simulator_status = Some(format!("Running on {name}"));
                        this.build_failed = false;
                        // Keep streaming across reinstalls; start the bridge once per device.
                        let udid = match &destination {
                            Destination::Simulator { udid, .. } => udid.clone(),
                            _ => String::new(),
                        };
                        let streaming = this
                            .native_preview
                            .as_ref()
                            .is_some_and(|host| host.simulator_udid() == Some(udid.as_str()));
                        if !streaming {
                            this.clear_host();
                            let (sender, receiver) = mpsc::unbounded();
                            match preview::SimulatorScreen::launch(&bridge, &udid, sender) {
                                Ok(screen) => {
                                    let host = Rc::new(Host::Simulator(screen));
                                    this.host_events =
                                        this.watch_host(Rc::downgrade(&host), receiver, cx);
                                    this.native_preview = Some(host);
                                }
                                Err(error) => output.push_str(&format!(
                                    "Could not show the simulator screen: {error:#}\n"
                                )),
                            }
                        }
                    }
                    (Ok(_), Some(Err(error))) => {
                        output.push_str(&format!("Could not launch on Simulator: {error}\n"));
                        this.simulator_status = Some("Launch failed".into());
                    }
                    (Ok(artifact), None) => {
                        let (sender, receiver) = mpsc::unbounded();
                        match Host::load(artifact, &destination, sender) {
                            Ok(host) => {
                                let host = Rc::new(host);
                                host.set_select_mode(this.selecting);
                                output.push_str(if host.is_remote() {
                                    "Interactive SwiftUI preview running in a separate process.\n"
                                } else {
                                    "Interactive SwiftUI preview ready.\n"
                                });
                                let events = this.watch_host(Rc::downgrade(&host), receiver, cx);
                                if host.is_remote()
                                    && this.native_preview.as_ref().is_some_and(|old| old.is_remote())
                                {
                                    // Keep the old process on screen until the new one has drawn.
                                    this.pending_host = Some(host);
                                    this.pending_events = events;
                                } else {
                                    this.pending_host = None;
                                    this.pending_events = Task::ready(());
                                    this.native_preview = Some(host);
                                    this.host_events = events;
                                }
                                this.build_failed = false;
                            }
                            Err(error) => output.push_str(&format!("{error:#}\n")),
                        }
                    }
                    (Err(_), _) => {}
                }
                if !this.build_failed
                    && let Some(declaration) = this.previews.get(index)
                    && !declaration.unsupported.is_empty()
                {
                    output.push_str(&format!(
                        "Not applied in this canvas: {}\n",
                        declaration.unsupported.join(", ")
                    ));
                }
                if this.build_failed {
                    cx.emit(DocumentEvent::BuildFailed);
                }
                this.build_output = output.into();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn clear_host(&mut self) {
        self.native_preview = None;
        self.pending_host = None;
        self.pending_events = Task::ready(());
    }

    fn watch_host(
        &mut self,
        host: Weak<Host>,
        mut events: mpsc::UnboundedReceiver<HostEvent>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this
                    .update(cx, |this, cx| this.host_event(&host, event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    fn host_event(&mut self, host: &Weak<Host>, event: HostEvent, cx: &mut Context<Self>) {
        let is = |slot: &Option<Rc<Host>>| {
            slot.as_ref()
                .is_some_and(|active| Weak::ptr_eq(&Rc::downgrade(active), host))
        };
        if is(&self.pending_host) {
            match event {
                HostEvent::Shown => {
                    // Promote; dropping the old host ends its process and panel.
                    self.native_preview = self.pending_host.take();
                    self.host_events = std::mem::replace(&mut self.pending_events, Task::ready(()));
                    cx.notify();
                    return;
                }
                HostEvent::Exited(_) => self.clear_host(),
                _ => {}
            }
        } else if !is(&self.native_preview) {
            return;
        }
        match event {
            HostEvent::Ready => cx.notify(),
            HostEvent::Shown => {}
            HostEvent::Fitted => cx.notify(),
            HostEvent::Log(line) => {
                self.append_output(&line);
                cx.notify();
            }
            HostEvent::Selected(text) => self.reveal_text(&text, cx),
            HostEvent::Exited(description) => {
                self.clear_host();
                self.append_output(&format!(
                    "{description}. The IDE kept running; press Run (⌘R) to restart the preview."
                ));
                self.crashed = Some(description);
                cx.notify();
            }
        }
    }

    fn append_output(&mut self, line: &str) {
        let mut output = self.build_output.to_string();
        output.push_str(line);
        output.push('\n');
        if output.len() > MAX_OUTPUT {
            let mut cut = output.len() - MAX_OUTPUT;
            while !output.is_char_boundary(cut) {
                cut += 1;
            }
            output.replace_range(..cut, "… earlier output truncated …\n");
        }
        self.build_output = output.into();
    }

    /// Finds the source of a view picked in selectable mode.
    fn reveal_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            self.append_output("Select: no text or accessibility label at that point.");
            cx.notify();
            return;
        }
        let mut files = vec![(self.path.clone(), self.editor.read(cx).value().to_string())];
        let unsaved = self
            .project
            .upgrade()
            .map(|project| project.read(cx).unsaved_buffers(cx.entity_id(), cx))
            .unwrap_or_default();
        if let Some(target) = &self.target {
            for path in target.sources.iter().filter(|path| **path != self.path) {
                let text = unsaved
                    .get(path)
                    .cloned()
                    .or_else(|| fs::read_to_string(path).ok());
                if let Some(text) = text {
                    files.push((path.clone(), text));
                }
            }
        }
        match preview::locate_text(text, &files) {
            Some((path, line, column)) => {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.append_output(&format!("Select: “{text}” → {name}:{line}"));
                cx.emit(DocumentEvent::Reveal { path, line, column });
            }
            None => self.append_output(&format!(
                "Select: “{text}” was not found in the target's source."
            )),
        }
        cx.notify();
    }

    /// iOS targets preview in the iOS canvas by default, so the controls look
    /// like iOS without booting a simulator.
    pub(crate) fn choose_default_destination(&mut self, cx: &mut Context<Self>) {
        if !self.can_preview() {
            return;
        }
        let path = self.path.clone();
        let task = cx.background_spawn(async move { preview::target::resolve(&path) });
        self.default_destination = cx.spawn(async move |this, cx| {
            let target = task.await;
            let _ = this.update(cx, |this, cx| {
                let ios = target.platform == preview::target::Platform::Ios;
                this.target.get_or_insert(target);
                if ios && !this.destination_chosen && this.destination == Destination::MacIsolated
                {
                    this.destination = Destination::IosCanvas;
                    cx.notify();
                }
            });
        });
    }

    pub(crate) fn set_destination(&mut self, destination: Destination, cx: &mut Context<Self>) {
        self.destination_chosen = true;
        if self.destination == destination {
            return;
        }
        self.destination = destination;
        self.fallback_note = None;
        self.clear_host();
        self.simulator_status = None;
        self.crashed = None;
        self.attempted_preview = None;
        if self.busy {
            self.preview_generation += 1;
        } else if self.preview_started {
            self.run(cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_select_mode(&mut self, cx: &mut Context<Self>) {
        self.selecting = !self.selecting;
        if let Some(host) = &self.native_preview {
            host.set_select_mode(self.selecting);
        }
        cx.notify();
    }

    pub(crate) fn toggle_dark(&mut self, cx: &mut Context<Self>) {
        self.dark = !self.dark;
        self.apply_simulator_settings(cx);
        cx.notify();
    }

    pub(crate) fn set_content_size(&mut self, size: &'static str, cx: &mut Context<Self>) {
        self.content_size = size;
        self.apply_simulator_settings(cx);
        cx.notify();
    }

    /// Applies appearance and Dynamic Type to the running simulator without relaunching.
    fn apply_simulator_settings(&mut self, cx: &mut Context<Self>) {
        let Destination::Simulator { udid, .. } = self.destination.clone() else {
            return;
        };
        if self.simulator_status.is_none() {
            return;
        }
        let settings = simulator::Launch {
            dark: self.dark,
            content_size: self.content_size,
            layout: self.current_layout(),
        };
        let task = cx.background_spawn(async move {
            let mut output = String::new();
            if let Ok(work) = tempfile::tempdir() {
                simulator::apply_settings(&udid, &settings, work.path(), &mut output);
            }
            output
        });
        cx.spawn(async move |this, cx| {
            let output = task.await;
            let _ = this.update(cx, |this, cx| {
                this.append_output(output.trim_end());
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether an edit to `path` can change this document's preview.
    pub(crate) fn depends_on(&self, path: &std::path::Path) -> bool {
        match &self.target {
            Some(target) => target.contains(path),
            None => path.parent() == self.path.parent(),
        }
    }
}

/// The simulator a preview moves to by itself: a booted iPhone if there is
/// one, else any iPhone, else the first device.
fn default_simulator() -> Option<simulator::Device> {
    let mut devices = simulator::devices();
    if devices.is_empty() {
        devices = simulator::refresh().unwrap_or_default();
    }
    devices
        .iter()
        .find(|d| d.booted && d.name.contains("iPhone"))
        .or_else(|| devices.iter().find(|d| d.name.contains("iPhone")))
        .or(devices.first())
        .cloned()
}

/// Reloads simulator devices in the background, then calls `done`.
pub fn refresh_devices(cx: &mut App, done: impl FnOnce(&mut App) + 'static) {
    let task = cx.background_spawn(async move { simulator::refresh() });
    cx.spawn(async move |cx| {
        let _ = task.await;
        cx.update(done);
    })
    .detach();
}

pub fn open_simulator() {
    let _ = std::process::Command::new("open")
        .args(["-a", "Simulator"])
        .spawn();
}
