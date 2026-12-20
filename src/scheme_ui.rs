//! Scheme menu, scheme editor, new scheme and manage schemes dialogs.
//! A child module of the navigator so it can use the project's state.

use super::Project;
use crate::{
    MUTED,
    schemes::{self, Argument, BuildEntry, Scheme, Settings, Variable},
    xcodeproj::TargetInfo,
};
use gpui_kit::{
    assets::IconName,
    base::Disableable,
    component::{
        Icon, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::{Input, InputState},
        menu::{DropdownMenu, PopupMenuItem},
    },
    prelude::*,
    *,
};
use std::path::PathBuf;

impl Project {
    /// The schemes listed in the menu (Manage Schemes can hide others).
    fn shown_schemes(&self) -> Vec<&Scheme> {
        self.schemes.iter().filter(|scheme| scheme.shown).collect()
    }

    pub(super) fn reload_schemes(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.xcode else {
            self.schemes.clear();
            self.scheme = None;
            return;
        };
        self.schemes = schemes::list(&project.bundle);
        let keep = self
            .scheme
            .as_ref()
            .is_some_and(|name| self.schemes.iter().any(|s| s.shown && &s.name == name));
        if !keep {
            self.scheme = self
                .schemes
                .iter()
                .filter(|s| s.shown)
                .find(|s| s.name == project.name)
                .or_else(|| self.schemes.iter().find(|s| s.shown))
                .map(|s| s.name.clone());
        }
        cx.notify();
    }

    fn selected_scheme(&self) -> Option<Scheme> {
        let name = self.scheme.as_ref()?;
        self.schemes.iter().find(|s| &s.name == name).cloned()
    }

    pub(super) fn scheme_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        let label = self.scheme.clone().unwrap_or_else(|| "No Scheme".into());
        let shown = self
            .shown_schemes()
            .into_iter()
            .map(|scheme| scheme.name.clone())
            .collect::<Vec<_>>();
        let current = self.scheme.clone();
        let has_scheme = current.is_some();
        let project = cx.weak_entity();
        let menu_project = cx.weak_entity();
        Button::new("titlebar-scheme")
            .ghost()
            .small()
            .icon(IconName::ChevronDown)
            .label(label)
            .accessibility_label("Scheme")
            .tooltip("Scheme")
            .dropdown_menu(move |mut menu, _, _| {
                for name in &shown {
                    let project = project.clone();
                    let chosen = name.clone();
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(current.as_ref() == Some(name))
                            .on_click(move |_, _, cx| {
                                let chosen = chosen.clone();
                                let _ = project.update(cx, |this, cx| {
                                    this.scheme = Some(chosen);
                                    cx.notify();
                                });
                            }),
                    );
                }
                if shown.is_empty() {
                    menu = menu.item(PopupMenuItem::new("No Schemes").disabled(true));
                }
                let (edit, new, manage) = (project.clone(), project.clone(), project.clone());
                menu.separator()
                    .item(
                        PopupMenuItem::new("Edit Scheme…")
                            .disabled(!has_scheme)
                            .on_click(move |_, window, cx| {
                                let _ = edit.update(cx, |this, cx| this.edit_scheme(window, cx));
                            }),
                    )
                    .item(PopupMenuItem::new("New Scheme…").on_click(move |_, window, cx| {
                        let _ = new.update(cx, |this, cx| this.new_scheme(window, cx));
                    }))
                    .item(
                        PopupMenuItem::new("Manage Schemes…").on_click(move |_, window, cx| {
                            let _ = manage.update(cx, |this, cx| this.manage_schemes(window, cx));
                        }),
                    )
            })
            .on_open_change(move |open, _, cx| {
                let _ = menu_project.update(cx, |this, cx| this.set_menu_open(*open, cx));
            })
    }

    pub(super) fn edit_scheme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(scheme) = self.selected_scheme() {
            self.open_scheme_editor(scheme, window, cx);
        }
    }

    fn open_scheme_editor(&mut self, scheme: Scheme, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = &self.xcode else { return };
        let settings = match schemes::read(&scheme.path) {
            Ok(settings) => settings,
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        let mut configurations = project
            .configurations
            .iter()
            .map(|config| config.name.clone())
            .collect::<Vec<_>>();
        if configurations.is_empty() {
            configurations = vec!["Debug".into(), "Release".into()];
        }
        let editor = cx.new(|cx| {
            SchemeEditor::new(
                scheme.clone(),
                settings,
                project.bundle.clone(),
                project.targets.clone(),
                configurations,
                window,
                cx,
            )
        });
        let this = cx.weak_entity();
        let title = format!("Edit Scheme “{}”", scheme.name);
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (editor, this) = (editor.clone(), this.clone());
            dialog
                .title(title.clone())
                .width(px(860.))
                .child(editor.clone())
                .confirm()
                .ok_text("Save")
                .on_ok(move |_, _, cx| {
                    let saved = editor.update(cx, |editor, cx| editor.save(cx));
                    if saved {
                        let _ = this.update(cx, |this, cx| this.reload_schemes(cx));
                    }
                    saved
                })
        });
    }

    pub(super) fn new_scheme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = &self.xcode else { return };
        if project.targets.is_empty() {
            self.error = Some("The project has no targets for a scheme".into());
            cx.notify();
            return;
        }
        let dialog_state = cx.new(|cx| NewScheme::new(project.bundle.clone(), project.targets.clone(), window, cx));
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (state, this) = (dialog_state.clone(), this.clone());
            dialog
                .title("New Scheme")
                .width(px(460.))
                .child(state.clone())
                .confirm()
                .ok_text("Create")
                .on_ok(move |_, _, cx| match state.update(cx, |state, cx| state.create(cx)) {
                    Some(name) => {
                        let _ = this.update(cx, |this, cx| {
                            this.reload_schemes(cx);
                            this.scheme = Some(name);
                            cx.notify();
                        });
                        true
                    }
                    None => false,
                })
        });
    }

    pub(super) fn manage_schemes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = &self.xcode else { return };
        let this = cx.weak_entity();
        let manager = cx.new(|_| SchemeManager {
            bundle: project.bundle.clone(),
            container: project.name.clone(),
            targets: project.targets.clone(),
            project: this,
            schemes: schemes::list(&project.bundle),
            error: None,
        });
        window.open_alert_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Manage Schemes")
                .width(px(720.))
                .child(manager.clone())
                .ok_text("Done")
        });
    }
}

// ---------------------------------------------------------------------------
// Shared bits

fn section_title(title: &'static str) -> Div {
    div()
        .pt_3()
        .pb_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(MUTED))
        .child(title)
}

fn labeled(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .py_1()
        .child(div().w(px(150.)).flex_none().text_size(px(12.)).child(label))
        .child(control)
}

/// A button that opens a menu of `options` and reports the chosen one.
fn choice(
    id: impl Into<ElementId>,
    current: &str,
    options: Vec<(String, String)>,
    on_pick: impl Fn(String, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let current_value = current.to_owned();
    let label = options
        .iter()
        .find(|(value, _)| *value == current_value)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| current.to_owned());
    let on_pick = std::rc::Rc::new(on_pick);
    Button::new(id)
        .outline()
        .small()
        .icon(IconName::ChevronDown)
        .label(label)
        .dropdown_menu(move |mut menu, _, _| {
            for (value, label) in &options {
                let on_pick = on_pick.clone();
                let value = value.clone();
                menu = menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(value == current_value)
                        .on_click(move |_, window, cx| on_pick(value.clone(), window, cx)),
                );
            }
            menu
        })
}

// ---------------------------------------------------------------------------
// Edit Scheme

/// A build action column: element id suffix, value and setter.
type BuildFlag = (&'static str, bool, fn(&mut BuildEntry, bool));

#[derive(Clone, Copy, PartialEq)]
enum Section {
    Build,
    Run,
    Test,
    Profile,
    Analyze,
    Archive,
}

const SECTIONS: [(Section, &str, IconName); 6] = [
    (Section::Build, "Build", IconName::Hammer),
    (Section::Run, "Run", IconName::Play),
    (Section::Test, "Test", IconName::CircleCheck),
    (Section::Profile, "Profile", IconName::Gauge),
    (Section::Analyze, "Analyze", IconName::Search),
    (Section::Archive, "Archive", IconName::Archive),
];

pub struct SchemeEditor {
    scheme: Scheme,
    settings: Settings,
    bundle: PathBuf,
    targets: Vec<TargetInfo>,
    configurations: Vec<String>,
    section: Section,
    arguments: Vec<(Entity<InputState>, bool)>,
    variables: Vec<(Entity<InputState>, Entity<InputState>, bool)>,
    error: Option<String>,
}

impl SchemeEditor {
    fn new(
        scheme: Scheme,
        settings: Settings,
        bundle: PathBuf,
        targets: Vec<TargetInfo>,
        configurations: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let arguments = settings
            .arguments
            .iter()
            .map(|argument| (Self::input(&argument.value, "Argument", window, cx), argument.enabled))
            .collect();
        let variables = settings
            .environment
            .iter()
            .map(|variable| {
                (
                    Self::input(&variable.name, "Name", window, cx),
                    Self::input(&variable.value, "Value", window, cx),
                    variable.enabled,
                )
            })
            .collect();
        Self {
            scheme,
            settings,
            bundle,
            targets,
            configurations,
            section: Section::Run,
            arguments,
            variables,
            error: None,
        }
    }

    fn input(value: &str, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let value = value.to_owned();
        cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
    }

    /// Writes the scheme; on failure keeps the dialog open with the error.
    fn save(&mut self, cx: &mut Context<Self>) -> bool {
        self.settings.arguments = self
            .arguments
            .iter()
            .map(|(input, enabled)| Argument {
                value: input.read(cx).value().to_string(),
                enabled: *enabled,
            })
            .collect();
        self.settings.environment = self
            .variables
            .iter()
            .map(|(name, value, enabled)| Variable {
                name: name.read(cx).value().to_string(),
                value: value.read(cx).value().to_string(),
                enabled: *enabled,
            })
            .collect();
        match schemes::save(&self.scheme.path, &self.settings, &self.bundle, &self.targets) {
            Ok(()) => true,
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
                false
            }
        }
    }

    fn configuration_row(&self, id: &'static str, value: &str, set: fn(&mut Settings, String), cx: &Context<Self>) -> impl IntoElement {
        let options = self
            .configurations
            .iter()
            .map(|name| (name.clone(), name.clone()))
            .collect();
        let editor = cx.weak_entity();
        labeled(
            "Build Configuration",
            choice(id, value, options, move |name, _, cx| {
                let _ = editor.update(cx, |editor, cx| {
                    set(&mut editor.settings, name);
                    cx.notify();
                });
            }),
        )
    }

    fn build_section(&self, cx: &Context<Self>) -> impl IntoElement {
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .py_1()
            .text_xs()
            .text_color(rgb(MUTED))
            .child(div().flex_1().child("Target"))
            .children(["Analyze", "Test", "Run", "Profile", "Archive"].map(|label| {
                div().w(px(58.)).flex_none().text_center().child(label)
            }))
            .child(div().w(px(28.)));
        let mut rows = div().flex().flex_col().child(header);
        for (index, entry) in self.settings.build.iter().enumerate() {
            let mut row = div()
                .flex()
                .items_center()
                .gap_2()
                .py_1()
                .border_t_1()
                .border_color(rgb(0x30323a))
                .child(div().flex_1().min_w_0().truncate().child(entry.name.clone()));
            let flags: [BuildFlag; 5] = [
                ("analyze", entry.analyzing, |e, v| e.analyzing = v),
                ("test", entry.testing, |e, v| e.testing = v),
                ("run", entry.running, |e, v| e.running = v),
                ("profile", entry.profiling, |e, v| e.profiling = v),
                ("archive", entry.archiving, |e, v| e.archiving = v),
            ];
            for (key, checked, set) in flags {
                row = row.child(
                    div().w(px(58.)).flex_none().flex().justify_center().child(
                        Checkbox::new(SharedString::from(format!("build-{index}-{key}")))
                            .checked(checked)
                            .on_click(cx.listener(move |this, value: &bool, _, cx| {
                                if let Some(entry) = this.settings.build.get_mut(index) {
                                    set(entry, *value);
                                }
                                cx.notify();
                            })),
                    ),
                );
            }
            row = row.child(
                Button::new(SharedString::from(format!("build-remove-{index}")))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Minus)
                    .tooltip("Remove from scheme")
                    .disabled(self.settings.build.len() == 1)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.settings.build.len() > 1 {
                            this.settings.build.remove(index);
                        }
                        cx.notify();
                    })),
            );
            rows = rows.child(row);
        }
        let missing = self
            .targets
            .iter()
            .filter(|target| !self.settings.build.iter().any(|entry| entry.target_id == target.id))
            .map(|target| (target.id.clone(), target.name.clone()))
            .collect::<Vec<_>>();
        let editor = cx.weak_entity();
        div()
            .flex()
            .flex_col()
            .child(section_title("Targets built by this scheme"))
            .child(rows)
            .child(
                div().pt_2().flex().child(
                    Button::new("build-add")
                        .ghost()
                        .small()
                        .icon(IconName::Plus)
                        .label("Add Target")
                        .disabled(missing.is_empty())
                        .dropdown_menu(move |mut menu, _, _| {
                            for (id, name) in &missing {
                                let (editor, id, name) = (editor.clone(), id.clone(), name.clone());
                                menu = menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| {
                                    let (id, name) = (id.clone(), name.clone());
                                    let _ = editor.update(cx, |this, cx| {
                                        this.settings.build.push(BuildEntry {
                                            target_id: id,
                                            name,
                                            running: true,
                                            testing: true,
                                            profiling: true,
                                            archiving: true,
                                            analyzing: true,
                                        });
                                        cx.notify();
                                    });
                                }));
                            }
                            menu
                        }),
                ),
            )
    }

    fn run_section(&self, cx: &Context<Self>) -> impl IntoElement {
        let editor = cx.weak_entity();
        let targets = self
            .targets
            .iter()
            .map(|target| (target.id.clone(), target.name.clone()))
            .collect::<Vec<_>>();
        let current_target = self.settings.run_target.clone().unwrap_or_default();
        let mut arguments = div().flex().flex_col().gap_1();
        for (index, (input, enabled)) in self.arguments.iter().enumerate() {
            arguments = arguments.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Checkbox::new(SharedString::from(format!("argument-{index}")))
                            .checked(*enabled)
                            .on_click(cx.listener(move |this, value: &bool, _, cx| {
                                if let Some(argument) = this.arguments.get_mut(index) {
                                    argument.1 = *value;
                                }
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1().child(Input::new(input).small()))
                    .child(
                        Button::new(SharedString::from(format!("argument-remove-{index}")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Minus)
                            .tooltip("Remove argument")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if index < this.arguments.len() {
                                    this.arguments.remove(index);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        let mut variables = div().flex().flex_col().gap_1();
        for (index, (name, value, enabled)) in self.variables.iter().enumerate() {
            variables = variables.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Checkbox::new(SharedString::from(format!("variable-{index}")))
                            .checked(*enabled)
                            .on_click(cx.listener(move |this, value: &bool, _, cx| {
                                if let Some(variable) = this.variables.get_mut(index) {
                                    variable.2 = *value;
                                }
                                cx.notify();
                            })),
                    )
                    .child(div().w(px(200.)).child(Input::new(name).small()))
                    .child(div().flex_1().child(Input::new(value).small()))
                    .child(
                        Button::new(SharedString::from(format!("variable-remove-{index}")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Minus)
                            .tooltip("Remove variable")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if index < this.variables.len() {
                                    this.variables.remove(index);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        div()
            .flex()
            .flex_col()
            .child(section_title("Info"))
            .child(self.configuration_row(
                "run-configuration",
                &self.settings.run_configuration,
                |settings, value| settings.run_configuration = value,
                cx,
            ))
            .child(labeled(
                "Executable",
                choice("run-target", &current_target, targets, move |id, _, cx| {
                    let _ = editor.update(cx, |this, cx| {
                        this.settings.run_target = Some(id);
                        cx.notify();
                    });
                }),
            ))
            .child(section_title("Arguments Passed On Launch"))
            .child(arguments)
            .child(
                div().pt_1().flex().child(
                    Button::new("argument-add")
                        .ghost()
                        .small()
                        .icon(IconName::Plus)
                        .label("Add Argument")
                        .on_click(cx.listener(|this, _, window, cx| {
                            let input = Self::input("", "Argument", window, cx);
                            input.update(cx, |input, cx| input.focus(window, cx));
                            this.arguments.push((input, true));
                            cx.notify();
                        })),
                ),
            )
            .child(section_title("Environment Variables"))
            .child(variables)
            .child(
                div().pt_1().flex().child(
                    Button::new("variable-add")
                        .ghost()
                        .small()
                        .icon(IconName::Plus)
                        .label("Add Variable")
                        .on_click(cx.listener(|this, _, window, cx| {
                            let name = Self::input("", "Name", window, cx);
                            let value = Self::input("", "Value", window, cx);
                            name.update(cx, |input, cx| input.focus(window, cx));
                            this.variables.push((name, value, true));
                            cx.notify();
                        })),
                ),
            )
    }
}

impl Render for SchemeEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut sidebar = div().w(px(150.)).flex_none().flex().flex_col().gap_1().pr_3();
        for (section, label, icon) in SECTIONS {
            let selected = self.section == section;
            sidebar = sidebar.child(
                div()
                    .id(SharedString::from(format!("scheme-section-{label}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .text_size(px(13.))
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |row| row.bg(rgb(0x343b4e)))
                    .when(!selected, |row| row.hover(|row| row.bg(rgb(0x2a2d38))))
                    .child(Icon::new(icon).size(px(14.)).text_color(rgb(MUTED)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.section = section;
                        cx.notify();
                    })),
            );
        }
        let content = match self.section {
            Section::Build => self.build_section(cx).into_any_element(),
            Section::Run => self.run_section(cx).into_any_element(),
            Section::Test => div()
                .child(section_title("Info"))
                .child(self.configuration_row(
                    "test-configuration",
                    &self.settings.test_configuration,
                    |settings, value| settings.test_configuration = value,
                    cx,
                ))
                .child(
                    div()
                        .pt_2()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Test plans and test targets are kept as they are in the scheme file."),
                )
                .into_any_element(),
            Section::Profile => div()
                .child(section_title("Info"))
                .child(self.configuration_row(
                    "profile-configuration",
                    &self.settings.profile_configuration,
                    |settings, value| settings.profile_configuration = value,
                    cx,
                ))
                .into_any_element(),
            Section::Analyze => div()
                .child(section_title("Info"))
                .child(self.configuration_row(
                    "analyze-configuration",
                    &self.settings.analyze_configuration,
                    |settings, value| settings.analyze_configuration = value,
                    cx,
                ))
                .into_any_element(),
            Section::Archive => div()
                .child(section_title("Info"))
                .child(self.configuration_row(
                    "archive-configuration",
                    &self.settings.archive_configuration,
                    |settings, value| settings.archive_configuration = value,
                    cx,
                ))
                .child(labeled(
                    "Options",
                    Checkbox::new("reveal-archive")
                        .label("Reveal Archive in Organizer")
                        .checked(self.settings.reveal_archive)
                        .on_click(cx.listener(|this, value: &bool, _, cx| {
                            this.settings.reveal_archive = *value;
                            cx.notify();
                        })),
                ))
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!(
                        "{} · {}",
                        if self.scheme.shared { "Shared scheme" } else { "Personal scheme" },
                        self.scheme.path.file_name().unwrap_or_default().to_string_lossy()
                    )),
            )
            .child(
                div()
                    .flex()
                    .h(px(420.))
                    .child(sidebar)
                    .child(
                        div()
                            .id("scheme-editor-content")
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .pl_3()
                            .border_l_1()
                            .border_color(rgb(0x30323a))
                            .child(content),
                    ),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(div().px_2().py_1().rounded_sm().bg(rgb(0x512e34)).text_xs().child(error))
            })
    }
}

// ---------------------------------------------------------------------------
// New Scheme

pub struct NewScheme {
    bundle: PathBuf,
    targets: Vec<TargetInfo>,
    target: usize,
    name: Entity<InputState>,
    shared: bool,
    error: Option<String>,
}

impl NewScheme {
    fn new(bundle: PathBuf, targets: Vec<TargetInfo>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let first = targets.first().map(|target| target.name.clone()).unwrap_or_default();
        let suggested = if schemes::list(&bundle).iter().any(|s| s.name == first) {
            schemes::copy_name(&bundle, &first)
        } else {
            first
        };
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Scheme name").default_value(suggested));
        name.update(cx, |input, cx| input.focus(window, cx));
        Self {
            bundle,
            targets,
            target: 0,
            name,
            shared: true,
            error: None,
        }
    }

    /// Creates the scheme and returns its name, or shows why it failed.
    fn create(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let name = self.name.read(cx).value().trim().to_owned();
        let target = self.targets.get(self.target)?;
        match schemes::create(&self.bundle, target, &name, self.shared) {
            Ok(_) => Some(name),
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
                None
            }
        }
    }
}

impl Render for NewScheme {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let options = self
            .targets
            .iter()
            .enumerate()
            .map(|(index, target)| (index.to_string(), target.name.clone()))
            .collect();
        let state = cx.weak_entity();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(labeled(
                "Target",
                choice("new-scheme-target", &self.target.to_string(), options, move |index, _, cx| {
                    let _ = state.update(cx, |this, cx| {
                        this.target = index.parse().unwrap_or(0);
                        cx.notify();
                    });
                }),
            ))
            .child(labeled("Name", div().flex_1().child(Input::new(&self.name).small())))
            .child(labeled(
                "",
                Checkbox::new("new-scheme-shared")
                    .label("Shared")
                    .checked(self.shared)
                    .on_click(cx.listener(|this, value: &bool, _, cx| {
                        this.shared = *value;
                        cx.notify();
                    })),
            ))
            .when_some(self.error.clone(), |view, error| {
                view.child(div().px_2().py_1().rounded_sm().bg(rgb(0x512e34)).text_xs().child(error))
            })
    }
}

// ---------------------------------------------------------------------------
// Manage Schemes

pub struct SchemeManager {
    bundle: PathBuf,
    container: String,
    targets: Vec<TargetInfo>,
    project: WeakEntity<Project>,
    schemes: Vec<Scheme>,
    error: Option<String>,
}

impl SchemeManager {
    /// Runs a change, then refreshes this list and the scheme menu.
    fn change(&mut self, cx: &mut Context<Self>, action: impl FnOnce(&Self) -> anyhow::Result<()>) {
        self.error = action(self).err().map(|error| error.to_string());
        self.schemes = schemes::list(&self.bundle);
        let _ = self.project.update(cx, |project, cx| project.reload_schemes(cx));
        cx.notify();
    }

    fn autocreate(&self) -> anyhow::Result<()> {
        let existing = schemes::list(&self.bundle);
        for target in &self.targets {
            let covered = existing.iter().any(|scheme| {
                schemes::read(&scheme.path).is_ok_and(|settings| {
                    settings.build.iter().any(|entry| entry.target_id == target.id)
                })
            });
            if !covered && !target.product_type.contains("test") {
                schemes::create(&self.bundle, target, &target.name, true)?;
            }
        }
        Ok(())
    }

    fn rename_dialog(&self, scheme: Scheme, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(scheme.name.clone()));
        input.update(cx, |input, cx| input.focus(window, cx));
        let manager = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (input, manager, scheme) = (input.clone(), manager.clone(), scheme.clone());
            dialog
                .title(format!("Rename “{}”", scheme.name))
                .child(Input::new(&input))
                .confirm()
                .ok_text("Rename")
                .on_ok(move |_, _, cx| {
                    let name = input.read(cx).value().to_string();
                    let scheme = scheme.clone();
                    let _ = manager.update(cx, |this, cx| {
                        this.change(cx, |this| schemes::rename(&this.bundle, &scheme, &name))
                    });
                    true
                })
        });
    }

    fn delete_dialog(&self, scheme: Scheme, window: &mut Window, cx: &mut Context<Self>) {
        let manager = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (manager, scheme) = (manager.clone(), scheme.clone());
            dialog
                .title(format!("Delete “{}”?", scheme.name))
                .description("The scheme file is removed from the project. This cannot be undone.")
                .confirm()
                .ok_text("Delete")
                .on_ok(move |_, _, cx| {
                    let scheme = scheme.clone();
                    let _ = manager.update(cx, |this, cx| this.change(cx, |_| schemes::delete(&scheme)));
                    true
                })
        });
    }
}

impl Render for SchemeManager {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .py_1()
            .text_xs()
            .text_color(rgb(MUTED))
            .child(div().w(px(44.)).child("Show"))
            .child(div().flex_1().child("Scheme"))
            .child(div().w(px(120.)).child("Container"))
            .child(div().w(px(56.)).child("Shared"))
            .child(div().w(px(140.)));
        let mut rows = div().id("scheme-list").flex().flex_col().max_h(px(320.)).overflow_y_scroll();
        for (index, scheme) in self.schemes.iter().enumerate() {
            let (show, share, edit, copy, rename, delete) = (
                scheme.clone(),
                scheme.clone(),
                scheme.clone(),
                scheme.clone(),
                scheme.clone(),
                scheme.clone(),
            );
            let project = self.project.clone();
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .border_t_1()
                    .border_color(rgb(0x30323a))
                    .child(
                        div().w(px(44.)).child(
                            Checkbox::new(SharedString::from(format!("scheme-shown-{index}")))
                                .checked(scheme.shown)
                                .on_click(cx.listener(move |this, value: &bool, _, cx| {
                                    let (scheme, value) = (show.clone(), *value);
                                    this.change(cx, |this| schemes::set_shown(&this.bundle, &scheme, value));
                                })),
                        ),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(scheme.name.clone()))
                    .child(
                        div()
                            .w(px(120.))
                            .truncate()
                            .text_color(rgb(MUTED))
                            .child(self.container.clone()),
                    )
                    .child(
                        div().w(px(56.)).child(
                            Checkbox::new(SharedString::from(format!("scheme-shared-{index}")))
                                .checked(scheme.shared)
                                .on_click(cx.listener(move |this, value: &bool, _, cx| {
                                    let (scheme, value) = (share.clone(), *value);
                                    this.change(cx, |this| schemes::set_shared(&this.bundle, &scheme, value));
                                })),
                        ),
                    )
                    .child(
                        div()
                            .w(px(140.))
                            .flex()
                            .gap_1()
                            .child(
                                Button::new(SharedString::from(format!("scheme-edit-{index}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Pencil)
                                    .tooltip("Edit Scheme")
                                    .on_click(move |_, window, cx| {
                                        let scheme = edit.clone();
                                        window.close_dialog(cx);
                                        let _ = project.update(cx, |project, cx| {
                                            project.open_scheme_editor(scheme, window, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("scheme-copy-{index}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Copy)
                                    .tooltip("Duplicate")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let scheme = copy.clone();
                                        this.change(cx, |this| {
                                            let name = schemes::copy_name(&this.bundle, &scheme.name);
                                            schemes::duplicate(&this.bundle, &scheme, &name).map(|_| ())
                                        });
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("scheme-rename-{index}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::TextCursorInput)
                                    .tooltip("Rename")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.rename_dialog(rename.clone(), window, cx)
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("scheme-delete-{index}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Trash)
                                    .tooltip("Delete")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.delete_dialog(delete.clone(), window, cx)
                                    })),
                            ),
                    ),
            );
        }
        if self.schemes.is_empty() {
            rows = rows.child(div().py_3().text_color(rgb(MUTED)).child("No schemes"));
        }
        let project = self.project.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(header)
            .child(rows)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("schemes-new")
                            .small()
                            .icon(IconName::Plus)
                            .label("New Scheme…")
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                let _ = project.update(cx, |project, cx| project.new_scheme(window, cx));
                            }),
                    )
                    .child(
                        Button::new("schemes-autocreate")
                            .small()
                            .label("Autocreate Schemes Now")
                            .tooltip("Create a shared scheme for each target that has none")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.change(cx, |this| this.autocreate());
                            })),
                    ),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(div().px_2().py_1().rounded_sm().bg(rgb(0x512e34)).text_xs().child(error))
            })
    }
}
