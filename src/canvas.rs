//! SwiftUI canvas: preview tabs, device size, variants and the native views.

use crate::navigator::Project;
use crate::preview::{Appearance, Chrome, Destination, Layout, simulator};
use crate::{MUTED, Workspace, bar};
use gpui_kit::{
    assets::IconName,
    base::{Disableable, ElementExt},
    component::{
        Icon, Selectable, Sizable, WindowExt,
        tooltip::Tooltip,
        button::{Button, ButtonVariants},
        input::{Input, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        tab::{Tab, TabBar},
    },
    prelude::*,
    *,
};
use std::{cell::Cell, cell::RefCell, rc::Rc};

/// Hardware look of a device preset.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Frame {
    /// Edge-to-edge iPhone with Dynamic Island.
    Phone { corner: f32, safe_top: f32 },
    /// iPhone with a Home button and square screen corners.
    HomeButtonPhone,
    Pad { corner: f32 },
    MacWindow,
}

/// Name, screen size in points (portrait) and frame.
pub const DEVICES: &[(&str, f32, f32, Frame)] = &[
    ("iPhone 16", 393., 852., Frame::Phone { corner: 55., safe_top: 59. }),
    ("iPhone 16 Pro Max", 440., 956., Frame::Phone { corner: 62., safe_top: 62. }),
    ("iPhone SE", 375., 667., Frame::HomeButtonPhone),
    ("iPad mini", 744., 1133., Frame::Pad { corner: 21.5 }),
    ("iPad Pro 13-inch", 1032., 1376., Frame::Pad { corner: 30. }),
    ("Mac Window", 800., 600., Frame::MacWindow),
    ("Mac Compact Window", 480., 360., Frame::MacWindow),
];

/// Space around the screen, in points, and how the screen itself looks.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Bezel {
    /// Top, right, bottom, left.
    pub insets: [f32; 4],
    pub outer_radius: f32,
    pub chrome: Chrome,
}

impl Bezel {
    /// A plain 1-point outline for sizes without a device.
    pub const PLAIN: Bezel = Bezel {
        insets: [1., 1., 1., 1.],
        outer_radius: 3.,
        chrome: Chrome {
            corner: 0.,
            safe_area: [0.; 4],
            island: None,
            status_bar: false,
            home_indicator: false,
        },
    };

    pub fn new(frame: Frame, landscape: bool) -> Self {
        let mut chrome = Chrome::default();
        let (insets, outer_radius) = match frame {
            Frame::Phone { corner, safe_top } => {
                chrome.corner = corner;
                chrome.island = Some((126., 37.));
                chrome.home_indicator = true;
                if landscape {
                    chrome.safe_area = [0., safe_top, 21., safe_top];
                } else {
                    chrome.safe_area = [safe_top, 0., 34., 0.];
                    chrome.status_bar = true;
                }
                ([13.; 4], corner + 13.)
            }
            Frame::HomeButtonPhone => {
                if landscape {
                    ([16., 72., 16., 72.], 56.)
                } else {
                    chrome.safe_area = [20., 0., 0., 0.];
                    chrome.status_bar = true;
                    ([72., 16., 72., 16.], 56.)
                }
            }
            Frame::Pad { corner } => {
                chrome.corner = corner;
                chrome.safe_area = [24., 0., 20., 0.];
                chrome.status_bar = true;
                chrome.home_indicator = true;
                ([18.; 4], corner + 18.)
            }
            Frame::MacWindow => ([28., 1., 1., 1.], 10.),
        };
        Self {
            insets,
            outer_radius,
            chrome,
        }
    }

    /// Screen plus bezel.
    pub fn outer(&self, screen: (f32, f32)) -> (f32, f32) {
        let [top, right, bottom, left] = self.insets;
        (screen.0 + left + right, screen.1 + top + bottom)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Device {
    /// Follow the declaration's `traits:`, filling the canvas by default.
    Automatic,
    Fill,
    SizeThatFits,
    Preset(usize),
    Custom(f32, f32),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Variants {
    Off,
    ColorScheme,
    LayoutDirection,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sizing {
    Fill,
    Fit,
    Fixed(f32, f32),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Canvas {
    pub device: Device,
    pub landscape: bool,
    pub variants: Variants,
    pub right_to_left: bool,
    pub show_frame: bool,
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            device: Device::Automatic,
            landscape: false,
            variants: Variants::Off,
            right_to_left: false,
            show_frame: true,
        }
    }
}

impl Canvas {
    pub fn sizing(&self, layout: Layout) -> Sizing {
        let fixed = |width: f32, height: f32| {
            if self.landscape {
                Sizing::Fixed(height, width)
            } else {
                Sizing::Fixed(width, height)
            }
        };
        match self.device {
            Device::Automatic => match layout {
                Layout::Default => Sizing::Fill,
                Layout::SizeThatFits => Sizing::Fit,
                Layout::Fixed(width, height) => Sizing::Fixed(width as f32, height as f32),
            },
            Device::Fill => Sizing::Fill,
            Device::SizeThatFits => Sizing::Fit,
            Device::Preset(index) => {
                let (_, width, height, _) = DEVICES[index.min(DEVICES.len() - 1)];
                fixed(width, height)
            }
            Device::Custom(width, height) => fixed(width, height),
        }
    }

    /// The frame drawn around fixed-size previews.
    pub fn bezel(&self) -> Bezel {
        match self.device {
            Device::Preset(index) if self.show_frame => {
                Bezel::new(DEVICES[index.min(DEVICES.len() - 1)].3, self.landscape)
            }
            _ => Bezel::PLAIN,
        }
    }

    pub fn device_label(&self, layout: Layout) -> String {
        match self.device {
            Device::Automatic => match layout {
                Layout::Default => "Automatic".into(),
                Layout::SizeThatFits => "Automatic · Size That Fits".into(),
                Layout::Fixed(width, height) => format!("Automatic · {width}×{height}"),
            },
            Device::Fill => "Fill Canvas".into(),
            Device::SizeThatFits => "Size That Fits".into(),
            Device::Preset(index) => DEVICES[index.min(DEVICES.len() - 1)].0.into(),
            Device::Custom(width, height) => format!("{width}×{height}"),
        }
    }

    /// Instances to show, with an optional caption each.
    pub fn variants(&self, dark: bool) -> Vec<(&'static str, Appearance)> {
        let rtl = self.right_to_left;
        let appearance = |dark, right_to_left| Appearance {
            dark,
            right_to_left,
        };
        match self.variants {
            Variants::Off => vec![("", appearance(dark, rtl))],
            Variants::ColorScheme => vec![
                ("Light", appearance(false, rtl)),
                ("Dark", appearance(true, rtl)),
            ],
            Variants::LayoutDirection => vec![
                ("Left to Right", appearance(dark, false)),
                ("Right to Left", appearance(dark, true)),
            ],
        }
    }
}

impl Bezel {
    /// Frame around a streamed simulator screen of `size` points. The device
    /// draws its own status bar, so only the screen shape is applied.
    pub fn simulator(size: (f32, f32)) -> Self {
        let (short, long) = (size.0.min(size.1), size.0.max(size.1));
        let ratio = long / short.max(1.);
        let landscape = size.0 > size.1;
        let mut bezel = if ratio > 1.9 {
            Bezel::new(Frame::Phone { corner: (short * 0.14).round(), safe_top: 0. }, landscape)
        } else if ratio > 1.7 {
            Bezel::new(Frame::HomeButtonPhone, landscape)
        } else {
            Bezel::new(Frame::Pad { corner: 18. }, landscape)
        };
        bezel.chrome = Chrome {
            corner: bezel.chrome.corner,
            ..Chrome::default()
        };
        bezel
    }
}

/// Size and frame used for the document's preview: the streamed simulator
/// screen when there is one, else the canvas settings.
pub fn effective_layout(doc: &Workspace) -> (Sizing, Bezel) {
    if doc.destination.is_simulator()
        && let Some(size) = doc.native_preview.as_ref().and_then(|host| host.screen_size())
    {
        return (Sizing::Fixed(size.0, size.1), Bezel::simulator(size));
    }
    (doc.canvas.sizing(doc.current_layout()), doc.canvas.bezel())
}

/// Fits `size` into `available`, never enlarging. Returns the scale.
pub fn fit_scale(size: (f32, f32), available: (f32, f32)) -> f32 {
    if size.0 <= 0. || size.1 <= 0. {
        return 1.;
    }
    (available.0 / size.0)
        .min(available.1 / size.1)
        .clamp(0.05, 1.)
}

/// Last painted bounds of each variant cell. Layout for fixed sizes depends on
/// the space available, which is only known after a paint.
pub type CellBounds = Rc<RefCell<Vec<Bounds<Pixels>>>>;

pub struct PaneState<'a> {
    pub document: Option<&'a Entity<Workspace>>,
    pub pinned: bool,
    /// A dialog or menu is open over the canvas; AppKit views would cover it.
    pub covered: bool,
}

pub fn preview_pane(state: PaneState, cx: &Context<Project>) -> impl IntoElement {
    let document = state.document.filter(|doc| doc.read(cx).can_preview());
    let Some(document) = document else {
        return div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x2b2d35))
            .child(
                bar()
                    .h(px(40.))
                    .px_3()
                    .child(title("SwiftUI Preview".into())),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(MUTED))
                    .child("Add #Preview to a Swift file"),
            )
            .into_any_element();
    };
    let doc = document.read(cx);
    div()
        .size_full()
        .min_w_0()
        .flex()
        .flex_col()
        .bg(rgb(0x2b2d35))
        .child(main_toolbar(document, doc, state.pinned, cx))
        .when(doc.previews.len() > 1, |pane| {
            pane.child(preview_tabs(document, doc))
        })
        .child(canvas_toolbar(document, doc, cx))
        .children(ios_notice(document, doc))
        .when(doc.preview_paused, |pane| {
            let resume = document.downgrade();
            pane.child(
                bar()
                    .h(px(32.))
                    .px_2()
                    .py_1()
                    .gap_1()
                    .text_xs()
                    .child(div().flex_1().min_w_0().child("Auto-update paused"))
                    .child(
                        Button::new("resume-updates")
                            .xsmall()
                            .label("Resume")
                            .accessibility_label("Resume automatic updates")
                            .on_click(move |_, _, cx| {
                                let _ = resume.update(cx, |doc, cx| doc.toggle_preview_updates(cx));
                            }),
                    ),
            )
        })
        .when(doc.build_failed && doc.native_preview.is_some(), |pane| {
            pane.child(
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(rgb(0xf2c46d))
                    .child("Build failed · Showing last successful preview"),
            )
        })
        .child(canvas(document, doc, state.covered))
        .child(footer(doc, cx))
        .into_any_element()
}

fn title(label: String) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

fn main_toolbar(
    document: &Entity<Workspace>,
    doc: &Workspace,
    pinned: bool,
    cx: &Context<Project>,
) -> impl IntoElement {
    let run_doc = document.downgrade();
    let updates_doc = document.downgrade();
    let reset_doc = document.downgrade();
    let pin_label = if pinned {
        format!("Unpin {}", doc.file_name())
    } else {
        format!("Pin {} Preview", doc.file_name())
    };
    bar()
        .h(px(40.))
        .px_3()
        .gap_1()
        .child(title(if pinned {
            doc.file_name()
        } else {
            "SwiftUI Preview".into()
        }))
        .child(
            Button::new("pin-preview")
                .ghost()
                .xsmall()
                .icon(if pinned {
                    IconName::PinOff
                } else {
                    IconName::Pin
                })
                .selected(pinned)
                .toggled(pinned)
                .tooltip(pin_label.clone())
                .accessibility_label(pin_label)
                .on_click(cx.listener(|project, _, _, cx| project.toggle_pin(cx))),
        )
        .when(doc.native_preview.is_some(), |bar| {
            bar.child(
                Button::new("reset-preview")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RotateCcw)
                    .tooltip("Reset Preview State")
                    .accessibility_label("Reset Preview State")
                    .on_click(move |_, _, cx| {
                        let _ = reset_doc.update(cx, |doc, cx| doc.reset_preview_state(cx));
                    }),
            )
        })
        .when(doc.preview_started && !doc.preview_paused, |bar| {
            bar.child(
                Button::new("preview-update-mode")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Pause)
                    .tooltip("Pause automatic updates")
                    .accessibility_label("Pause automatic updates")
                    .on_click(move |_, _, cx| {
                        let _ = updates_doc.update(cx, |doc, cx| doc.toggle_preview_updates(cx));
                    }),
            )
        })
        .child(
            Button::new("run-preview")
                .primary()
                .xsmall()
                .when(!doc.preview_paused, |button| button.icon(IconName::Play))
                .label(if doc.busy {
                    "Building"
                } else if doc.preview_paused {
                    "Build & Resume"
                } else {
                    "Run"
                })
                .tooltip(if doc.preview_paused {
                    "Build and Resume (⌘R)"
                } else {
                    "Run Preview (⌘R)"
                })
                .disabled(doc.busy)
                .on_click(move |_, _, cx| {
                    let _ = run_doc.update(cx, |doc, cx| doc.run(cx));
                }),
        )
}

fn preview_tabs(document: &Entity<Workspace>, doc: &Workspace) -> impl IntoElement {
    let select = document.downgrade();
    TabBar::new(("preview-tabs", document.entity_id()))
        .w_full()
        .h(px(30.))
        .flex_none()
        .bg(rgb(0x262830))
        .max_width(px(180.))
        .menu(true)
        .selected_index(doc.preview_index)
        .children(doc.previews.iter().enumerate().map(|(index, declaration)| {
            let live = index == doc.preview_index && doc.native_preview.is_some();
            Tab::new()
                .label(declaration.name.clone())
                .aria_label(format!("#Preview {}", declaration.name))
                .when(live, |tab| {
                    tab.suffix(
                        div()
                            .pr_2()
                            .child(div().size(px(6.)).rounded_full().bg(rgb(0x63d48b))),
                    )
                })
        }))
        .on_click(move |index: &usize, _, cx| {
            let _ = select.update(cx, |doc, cx| doc.select_preview(*index, cx));
        })
}

/// An iOS target previewed on the Mac uses macOS controls; offer the simulator.
fn ios_notice(document: &Entity<Workspace>, doc: &Workspace) -> Option<impl IntoElement> {
    let ios = doc
        .target
        .as_ref()
        .is_some_and(|target| target.platform == crate::preview::target::Platform::Ios);
    if !ios || doc.destination.is_simulator() {
        return None;
    }
    let device = simulator::devices()
        .into_iter()
        .max_by_key(|device| device.booted)?;
    let doc = document.downgrade();
    let label = format!("Run on {}", device.name);
    Some(
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .bg(rgb(0x2f3a4f))
            .text_xs()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child("iOS target shown with macOS SwiftUI: controls look like a Mac."),
            )
            .child(
                Button::new("run-on-simulator")
                    .xsmall()
                    .icon(IconName::Smartphone)
                    .label(label)
                    .on_click(move |_, _, cx| {
                        let destination = Destination::Simulator {
                            udid: device.udid.clone(),
                            name: device.name.clone(),
                        };
                        let _ = doc.update(cx, |doc, cx| doc.set_destination(destination, cx));
                    }),
            ),
    )
}

fn canvas_toolbar(
    document: &Entity<Workspace>,
    doc: &Workspace,
    cx: &Context<Project>,
) -> impl IntoElement {
    let layout = doc.current_layout();
    let sizing = doc.canvas.sizing(layout);
    let settings = doc.canvas;
    let device_doc = document.downgrade();
    let variants_doc = document.downgrade();
    let rotate_doc = document.downgrade();
    let scheme_doc = document.downgrade();
    let direction_doc = document.downgrade();
    let custom_doc = document.downgrade();
    let menu_project = cx.weak_entity();
    let variants_project = cx.weak_entity();
    let destination_project = cx.weak_entity();
    let size_project = cx.weak_entity();
    let destination_doc = document.downgrade();
    let select_doc = document.downgrade();
    let type_doc = document.downgrade();
    let simulator = doc.destination.is_simulator();
    let destination = doc.destination.clone();
    let content_size = doc.content_size;
    let selecting = doc.selecting;
    let on_menu = move |project: WeakEntity<Project>| {
        move |open: &bool, _: &mut Window, cx: &mut App| {
            let _ = project.update(cx, |project, cx| project.set_menu_open(*open, cx));
        }
    };
    bar()
        .h(px(34.))
        .px_2()
        .gap_1()
        .bg(rgb(0x272930))
        .child(
            Button::new("preview-destination")
                .ghost()
                .xsmall()
                .icon(if simulator {
                    IconName::Smartphone
                } else {
                    IconName::Laptop
                })
                .when(simulator, |button| button.label(destination.label()))
                .tooltip(format!("Run Destination: {}", destination.label()))
                .accessibility_label("Run Destination")
                .dropdown_menu(move |menu, _, _| {
                    let item = |label: String, target: Destination| {
                        let doc = destination_doc.clone();
                        PopupMenuItem::new(label)
                            .checked(destination == target)
                            .on_click(move |_, _, cx| {
                                let target = target.clone();
                                let _ = doc.update(cx, |doc, cx| doc.set_destination(target, cx));
                            })
                    };
                    let mut menu = menu
                        .item(item("My Mac".into(), Destination::MacIsolated))
                        .item(item(
                            "My Mac (in IDE process)".into(),
                            Destination::MacInProcess,
                        ))
                        .separator()
                        .label("iOS Simulator");
                    let devices = simulator::devices();
                    for device in &devices {
                        menu = menu.item(item(
                            format!(
                                "{} · {}{}",
                                device.name,
                                device.runtime,
                                if device.booted { " · Booted" } else { "" }
                            ),
                            Destination::Simulator {
                                udid: device.udid.clone(),
                                name: device.name.clone(),
                            },
                        ));
                    }
                    if devices.is_empty() {
                        menu = menu.item(PopupMenuItem::new("No simulators found").disabled(true));
                    }
                    menu.separator().item(
                        PopupMenuItem::new("Refresh Simulators").on_click(|_, _, cx| {
                            crate::preview_session::refresh_devices(cx, |_| {});
                        }),
                    )
                })
                .on_open_change(on_menu(destination_project)),
        )
        .when(!simulator, |bar| bar.child(
            Button::new("preview-device")
                .ghost()
                .xsmall()
                .icon(match sizing {
                    Sizing::Fill => IconName::Maximize,
                    Sizing::Fit => IconName::Shrink,
                    Sizing::Fixed(width, _) if width < 700. => IconName::Smartphone,
                    Sizing::Fixed(..) => IconName::Monitor,
                })
                .label(settings.device_label(layout))
                .tooltip("Canvas Size")
                .dropdown_menu(move |menu, _, _| {
                    let item = |label: &str, device: Device| {
                        let doc = device_doc.clone();
                        PopupMenuItem::new(label.to_owned())
                            .checked(settings.device == device)
                            .on_click(move |_, _, cx| {
                                let _ = doc.update(cx, |doc, cx| doc.set_device(device, cx));
                            })
                    };
                    let mut menu = menu
                        .item(item("Automatic (from traits)", Device::Automatic))
                        .item(item("Fill Canvas", Device::Fill))
                        .item(item("Size That Fits", Device::SizeThatFits))
                        .separator();
                    for (index, (name, width, height, _)) in DEVICES.iter().enumerate() {
                        menu = menu.item(item(
                            &format!("{name}  {width}×{height}"),
                            Device::Preset(index),
                        ));
                    }
                    let custom = custom_doc.clone();
                    let frame_doc = device_doc.clone();
                    menu.separator()
                        .item(
                            PopupMenuItem::new("Show Device Frame")
                                .checked(settings.show_frame)
                                .on_click(move |_, _, cx| {
                                    let _ = frame_doc.update(cx, |doc, cx| {
                                        doc.canvas.show_frame = !doc.canvas.show_frame;
                                        cx.notify();
                                    });
                                }),
                        )
                        .item(
                        PopupMenuItem::new("Custom Size…")
                            .checked(matches!(settings.device, Device::Custom(..)))
                            .on_click(move |_, window, cx| {
                                custom_size_dialog(custom.clone(), settings, window, cx)
                            }),
                    )
                })
                .on_open_change(on_menu(menu_project)),
        ))
        .when(!simulator, |bar| bar.child(
            Button::new("preview-orientation")
                .ghost()
                .xsmall()
                .icon(IconName::RotateCw)
                .selected(settings.landscape)
                .toggled(settings.landscape)
                .disabled(!matches!(
                    settings.device,
                    Device::Preset(_) | Device::Custom(..)
                ))
                .tooltip(if settings.landscape {
                    "Portrait"
                } else {
                    "Landscape"
                })
                .accessibility_label("Rotate Canvas")
                .on_click(move |_, _, cx| {
                    let _ = rotate_doc.update(cx, |doc, cx| {
                        doc.canvas.landscape = !doc.canvas.landscape;
                        cx.notify();
                    });
                }),
        ))
        .child(div().flex_1())
        .when(!simulator, |bar| {
            bar.child(
                Button::new("preview-select")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Scan)
                    .selected(selecting)
                    .toggled(selecting)
                    .tooltip(if selecting {
                        "Selectable Mode: click a view to show its source · click to leave"
                    } else {
                        "Selectable Mode: click a view to show its source"
                    })
                    .accessibility_label("Selectable Mode")
                    .on_click(move |_, _, cx| {
                        let _ = select_doc.update(cx, |doc, cx| doc.toggle_select_mode(cx));
                    }),
            )
        })
        .when(simulator, |bar| {
            bar.child(
                Button::new("preview-dynamic-type")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ALargeSmall)
                    .tooltip("Dynamic Type")
                    .accessibility_label("Dynamic Type")
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                        for (value, label) in simulator::CONTENT_SIZES {
                            let doc = type_doc.clone();
                            menu = menu.item(
                                PopupMenuItem::new(*label)
                                    .checked(content_size == *value)
                                    .on_click(move |_, _, cx| {
                                        let _ = doc
                                            .update(cx, |doc, cx| doc.set_content_size(value, cx));
                                    }),
                            );
                        }
                        menu
                    })
                    .on_open_change(on_menu(size_project)),
            )
        })
        .when(!simulator, |bar| bar.child(
            Button::new("preview-variants")
                .ghost()
                .xsmall()
                .icon(IconName::Grid2x2)
                .selected(settings.variants != Variants::Off)
                .toggled(settings.variants != Variants::Off)
                .tooltip("Variants")
                .accessibility_label("Variants")
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    let item = |label: &str, variants: Variants| {
                        let doc = variants_doc.clone();
                        PopupMenuItem::new(label.to_owned())
                            .checked(settings.variants == variants)
                            .on_click(move |_, _, cx| {
                                let _ = doc.update(cx, |doc, cx| {
                                    doc.canvas.variants = variants;
                                    cx.notify();
                                });
                            })
                    };
                    menu.item(item("Single Preview", Variants::Off))
                        .separator()
                        .item(item("Color Scheme Variants", Variants::ColorScheme))
                        .item(item("Layout Direction Variants", Variants::LayoutDirection))
                })
                .on_open_change(on_menu(variants_project)),
        ))
        .child(
            Button::new("preview-scheme")
                .ghost()
                .xsmall()
                .icon(if doc.dark {
                    IconName::Moon
                } else {
                    IconName::Sun
                })
                .disabled(!simulator && settings.variants == Variants::ColorScheme)
                .tooltip(if doc.dark {
                    "Dark Appearance · switch to Light"
                } else {
                    "Light Appearance · switch to Dark"
                })
                .accessibility_label("Color Scheme")
                .on_click(move |_, _, cx| {
                    let _ = scheme_doc.update(cx, |doc, cx| doc.toggle_dark(cx));
                }),
        )
        .when(!simulator, |bar| bar.child(
            Button::new("preview-direction")
                .ghost()
                .xsmall()
                .icon(IconName::Languages)
                .selected(settings.right_to_left)
                .toggled(settings.right_to_left)
                .disabled(settings.variants == Variants::LayoutDirection)
                .tooltip(if settings.right_to_left {
                    "Right-to-Left Layout · switch to Left-to-Right"
                } else {
                    "Left-to-Right Layout · switch to Right-to-Left"
                })
                .accessibility_label("Layout Direction")
                .on_click(move |_, _, cx| {
                    let _ = direction_doc.update(cx, |doc, cx| {
                        doc.canvas.right_to_left = !doc.canvas.right_to_left;
                        cx.notify();
                    });
                }),
        ))
}

fn custom_size_dialog(
    document: WeakEntity<Workspace>,
    settings: Canvas,
    window: &mut Window,
    cx: &mut App,
) {
    let (width, height) = match settings.device {
        Device::Custom(width, height) => (width, height),
        Device::Preset(index) => (DEVICES[index].1, DEVICES[index].2),
        _ => (393., 852.),
    };
    let width_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Width")
            .default_value(format!("{width}"))
    });
    let height_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Height")
            .default_value(format!("{height}"))
    });
    let initial_focus = Cell::new(true);
    window.open_alert_dialog(cx, move |dialog, window, cx| {
        if initial_focus.replace(false) {
            width_input.focus_handle(cx).focus(window, cx);
        }
        let (document, width_input, height_input) = (
            document.clone(),
            width_input.clone(),
            height_input.clone(),
        );
        dialog
            .title("Custom Canvas Size")
            .description("Width and height in points, 1 to 4000.")
            .confirm()
            .ok_text("Apply")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(Input::new(&width_input))
                    .child("×")
                    .child(Input::new(&height_input)),
            )
            .on_ok(move |_, _, cx| {
                let parse = |input: &Entity<InputState>| {
                    input
                        .read(cx)
                        .value()
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|value| (1. ..=4000.).contains(value))
                };
                let (Some(width), Some(height)) = (parse(&width_input), parse(&height_input))
                else {
                    return false;
                };
                let _ = document.update(cx, |doc, cx| {
                    doc.canvas.landscape = false;
                    doc.set_device(Device::Custom(width.round(), height.round()), cx)
                });
                true
            })
    });
}

fn canvas(document: &Entity<Workspace>, doc: &Workspace, covered: bool) -> impl IntoElement {
    let (sizing, bezel) = effective_layout(doc);
    let streaming = doc.destination.is_simulator() && doc.native_preview.is_some();
    let variants = if doc.destination.is_simulator() {
        vec![("", Appearance { dark: doc.dark, right_to_left: false })]
    } else {
        doc.canvas.variants(doc.dark)
    };
    let native = doc.native_preview.clone();
    let cells = doc.canvas_cells.clone();
    let weak_doc = document.downgrade();
    let mut grid = div()
        .id(("preview-canvas", document.entity_id()))
        .flex()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .gap_3()
        .p_3()
        .text_color(rgb(MUTED))
        .text_center()
        .bg(rgb(0x1f2027));
    // Variants of tall content sit side by side; wide content stacks.
    let stack = matches!(sizing, Sizing::Fixed(width, height) if width > height);
    grid = if stack { grid.flex_col() } else { grid.flex_row() };

    if doc.destination.is_simulator() && (!streaming || sizing == Sizing::Fill) {
        return grid
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .child(Icon::new(IconName::Smartphone).size(px(40.)))
            .child(
                div()
                    .text_color(rgb(0xe1e4ed))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(doc.destination.label()),
            )
            .child(match (&doc.simulator_status, doc.busy) {
                (_, true) => "Booting, building and installing…".to_owned(),
                (Some(_), _) if streaming => "Connecting to the simulator screen…".into(),
                (Some(status), _) => format!("{status}. The screen could not be shown here; see Build Console."),
                (None, _) if doc.build_failed => "Build failed. See Build Console.".into(),
                (None, _) => "Run #Preview with ⌘R to install it on the simulator.".into(),
            })
            .child(div().text_xs().child(
                "The simulator runs in the background and its screen appears here. \
                 Edits reinstall the app after you stop typing.",
            ))
            .child(
                Button::new("open-simulator")
                    .xsmall()
                    .icon(IconName::Smartphone)
                    .label("Open Simulator App")
                    .on_click(|_, _, _| crate::preview_session::open_simulator()),
            )
            .into_any_element();
    }
    let Some(native) = native else {
        return grid
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .when_some(doc.crashed.clone(), |grid, crashed| {
                grid.child(
                    Icon::new(IconName::TriangleAlert)
                        .size(px(28.))
                        .text_color(rgb(0xf2c46d)),
                )
                .child(div().text_color(rgb(0xe1e4ed)).child(crashed))
                .child(div().text_xs().child(
                    "The IDE kept running. Fix the code and press Run (⌘R) to restart.",
                ))
            })
            .when(doc.crashed.is_none(), |grid| {
                grid.child(match () {
                    _ if doc.preview_paused => "Preview paused",
                    _ if doc.busy => "Building SwiftUI…",
                    _ if doc.build_failed => "Build failed. See Build Console.",
                    _ if doc.preview_started => "Waiting for SwiftUI build…",
                    _ => "Run #Preview with ⌘R",
                })
            })
            .into_any_element();
    };
    // A rebuilt helper process draws underneath until it replaces the current one.
    let hosts: Rc<Vec<Rc<crate::preview::Host>>> = Rc::new(
        std::iter::once(native.clone())
            .chain(doc.pending_host.clone())
            .collect(),
    );
    for host in hosts.iter() {
        if covered {
            host.unmount();
        } else {
            host.retain(variants.len());
        }
    }
    let previous = cells.borrow().clone();
    for (slot, (caption, appearance)) in variants.into_iter().enumerate() {
        let area_bounds = previous.get(slot).copied();
        let cells = cells.clone();
        let native = native.clone();
        let weak_doc = weak_doc.clone();
        // Content size in points before scaling to the cell.
        let available = area_bounds.map(|bounds| {
            (
                f32::from(bounds.size.width) - 16.,
                f32::from(bounds.size.height) - 16.,
            )
        });
        let logical = match sizing {
            Sizing::Fill => None,
            Sizing::Fixed(width, height) => Some((width, height)),
            // A helper process answers asynchronously; lay out once it has.
            Sizing::Fit => available.and_then(|_| {
                let size = native
                    .fitting_size(appearance.right_to_left, size(px(4000.), px(4000.)))?;
                Some((f32::from(size.width), f32::from(size.height)))
            }),
        };
        let screen = match (logical, available) {
            (Some(logical), Some(available)) => {
                let outer = bezel.outer(logical);
                let scale = fit_scale(outer, (available.0.max(1.), available.1.max(1.)));
                let mount = hosts.clone();
                let chrome = bezel.chrome;
                Some(device_frame(bezel, logical, scale, appearance.dark,
                    div().size_full().when(!covered, |screen| {
                        screen.on_prepaint(move |bounds, window, cx| {
                            let logical = size(px(logical.0), px(logical.1));
                            window.defer(cx, move |window, _| {
                                for host in mount.iter() {
                                    host.mount(slot, bounds, logical, appearance, chrome, window);
                                }
                            });
                        })
                    }),
                ))
            }
            (None, _) if sizing == Sizing::Fill => {
                let mount = hosts.clone();
                Some(
                    div()
                        .size_full()
                        .when(!covered, |screen| {
                            screen.on_prepaint(move |bounds, window, cx| {
                                window.defer(cx, move |window, _| {
                                    for host in mount.iter() {
                                        host.mount(
                                            slot,
                                            bounds,
                                            bounds.size,
                                            appearance,
                                            Chrome::default(),
                                            window,
                                        );
                                    }
                                });
                            })
                        })
                        .into_any_element(),
                )
            }
            // The cell has not been measured yet; the next frame lays it out.
            _ => None,
        };
        let area = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .items_center()
            .justify_center()
            .on_prepaint(move |bounds, window, cx| {
                let mut cells = cells.borrow_mut();
                if cells.len() <= slot {
                    cells.resize(slot + 1, Bounds::default());
                }
                if cells[slot] != bounds {
                    cells[slot] = bounds;
                    // Lay out again with the measured space on the next frame.
                    let weak_doc = weak_doc.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = weak_doc.update(cx, |_, cx| cx.notify());
                    });
                }
            })
            .children(screen);
        grid = grid.child(
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .when(!caption.is_empty(), |cell| {
                    cell.child(div().flex_none().text_xs().child(caption))
                })
                .child(area),
        );
    }
    grid.into_any_element()
}

/// Draws the device around `screen`, which is positioned exactly where the
/// preview's native view will be mounted.
fn device_frame(
    bezel: Bezel,
    logical: (f32, f32),
    scale: f32,
    dark: bool,
    screen: Div,
) -> AnyElement {
    let [top, right, bottom, left] = bezel.insets.map(|inset| inset * scale);
    let (width, height) = bezel.outer(logical);
    let (width, height) = (width * scale, height * scale);
    let screen = screen
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(logical.0 * scale))
        .h(px(logical.1 * scale));
    if bezel == Bezel::PLAIN {
        return div()
            .flex_none()
            .relative()
            .w(px(width))
            .h(px(height))
            .rounded_sm()
            .bg(rgb(0x4a4e5c))
            .child(screen)
            .into_any_element();
    }
    let radius = px(bezel.outer_radius * scale);
    let mut body = div()
        .relative()
        .w(px(width))
        .h(px(height))
        .rounded(radius)
        .bg(rgb(0x0b0b0d));
    let landscape = logical.0 > logical.1;
    if bezel.insets[0] == 28. {
        // Mac window: title bar with window controls.
        let bar = if dark { 0x2d2f36 } else { 0xe6e6e8 };
        body = body.bg(rgb(bar)).child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .h(px(top))
                .flex()
                .items_center()
                .gap(px(8. * scale))
                .pl(px(12. * scale))
                .children([0xff5f57, 0xfebc2e, 0x28c840].map(|color| {
                    div()
                        .size(px(12. * scale))
                        .rounded_full()
                        .bg(rgb(color))
                })),
        );
    } else if bezel.chrome.corner == 0. {
        // Home button iPhone: speaker above the screen, button below.
        let (button, speaker) = (46. * scale, (60. * scale, 6. * scale));
        let speaker_box = div()
            .absolute()
            .rounded_full()
            .bg(rgb(0x2a2c31));
        let button_box = div()
            .absolute()
            .size(px(button))
            .rounded_full()
            .border_2()
            .border_color(rgb(0x2f3137));
        body = if landscape {
            body.child(
                speaker_box
                    .left(px((left - speaker.1) / 2.))
                    .top(px((height - speaker.0) / 2.))
                    .w(px(speaker.1))
                    .h(px(speaker.0)),
            )
            .child(
                button_box
                    .left(px(width - right + (right - button) / 2.))
                    .top(px((height - button) / 2.)),
            )
        } else {
            body.child(
                speaker_box
                    .top(px((top - speaker.1) / 2.))
                    .left(px((width - speaker.0) / 2.))
                    .w(px(speaker.0))
                    .h(px(speaker.1)),
            )
            .child(
                button_box
                    .top(px(height - bottom + (bottom - button) / 2.))
                    .left(px((width - button) / 2.)),
            )
        };
    }
    // A thin outline keeps the dark bezel visible on the dark canvas.
    div()
        .flex_none()
        .p(px(1.))
        .rounded(radius + px(1.))
        .bg(rgb(0x3d404a))
        .child(body.child(screen))
        .into_any_element()
}

fn footer(doc: &Workspace, cx: &App) -> impl IntoElement {
    let name = doc
        .previews
        .get(doc.preview_index)
        .map_or("#Preview", |declaration| declaration.name.as_str());
    let status = if doc.preview_paused {
        "Automatic updates paused"
    } else if doc.busy {
        "Building"
    } else if doc.build_failed {
        "Build failed"
    } else if doc.preview_started
        && doc
            .attempted_preview
            .as_ref()
            .is_none_or(|(source, index)| {
                source != &doc.editor.read(cx).value() || *index != doc.preview_index
            })
    {
        "Waiting to rebuild"
    } else if doc.native_preview.is_some() {
        "Live"
    } else {
        ""
    };
    let (sizing, bezel) = effective_layout(doc);
    let size = match (sizing, &doc.native_preview) {
        (Sizing::Fixed(width, height), _) => {
            let scale = doc
                .canvas_cells
                .borrow()
                .first()
                .map(|bounds| {
                    fit_scale(
                        bezel.outer((width, height)),
                        (
                            f32::from(bounds.size.width) - 16.,
                            f32::from(bounds.size.height) - 16.,
                        ),
                    )
                })
                .unwrap_or(1.);
            format!("{width}×{height} pt · {:.0}%", scale * 100.)
        }
        (Sizing::Fit, Some(native)) => native
            .fitting_size(doc.canvas.right_to_left, size(px(4000.), px(4000.)))
            .map(|size| {
                format!(
                    "{:.0}×{:.0} pt",
                    f32::from(size.width),
                    f32::from(size.height)
                )
            })
            .unwrap_or_default(),
        _ => String::new(),
    };
    let unsupported = doc
        .previews
        .get(doc.preview_index)
        .map(|declaration| declaration.unsupported.join(", "))
        .filter(|list| !list.is_empty());
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .text_xs()
        .text_color(rgb(MUTED))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(if status.is_empty() {
                    name.to_owned()
                } else {
                    format!("{status} · {name}")
                }),
        )
        .when_some(unsupported, |footer, list| {
            footer.child(
                div()
                    .id("unsupported-traits")
                    .flex_none()
                    .text_color(rgb(0xf2c46d))
                    .child(Icon::new(IconName::TriangleAlert).size(px(12.)))
                    .tooltip(move |window, cx| {
                        Tooltip::new(format!("Not applied in the macOS canvas: {list}"))
                            .build(window, cx)
                    }),
            )
        })
        .when(!size.is_empty(), |footer| {
            footer.child(div().flex_none().child(size))
        })
}
