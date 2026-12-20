//! The project document: project/target selection and configuration-specific settings.
use crate::{
    EDGE, EDITOR_BG, MUTED, bar,
    xcodeproj::{self, Level, XcodeProject},
};
use gpui_kit::{
    assets::IconName,
    base::Disableable,
    component::{
        Icon, IndexPath, Selectable, Sizable, WindowExt,
        button::{Button, ButtonVariants},
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState},
        notification::Notification,
        searchable_list::{SearchableListItem, SearchableVec},
        select::{Select, SelectEvent, SelectState},
    },
    prelude::*,
    *,
};
use std::{cell::Cell, collections::BTreeMap};

#[derive(Clone, Copy, PartialEq)]
enum Section {
    General,
    Signing,
    Settings,
    Phases,
}

#[derive(Clone)]
struct NamedChoice {
    id: String,
    name: SharedString,
}

impl SearchableListItem for NamedChoice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.name.clone()
    }
    fn value(&self) -> &String {
        &self.id
    }
}

const CUSTOM_TEAM: &str = "Enter Team ID…";
const SIGNING_STYLES: [&str; 2] = ["Automatic", "Manual"];

pub struct ProjectChanged;
pub struct ProjectEditor {
    pub project: XcodeProject,
    target: Option<usize>,
    configuration: String,
    configuration_select: Entity<SelectState<Vec<String>>>,
    signing_select: Entity<SelectState<Vec<String>>>,
    team_select: Entity<SelectState<SearchableVec<NamedChoice>>>,
    installed_teams: BTreeMap<String, String>,
    section: Section,
    search: Entity<InputState>,
    focus: FocusHandle,
    error: Option<String>,
}
impl EventEmitter<ProjectChanged> for ProjectEditor {}
impl ProjectEditor {
    pub fn new(project: XcodeProject, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter build settings"));
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let configurations = project
            .configurations
            .iter()
            .map(|config| config.name.clone())
            .collect::<Vec<_>>();
        let index = configurations
            .iter()
            .position(|name| name == "Debug")
            .or_else(|| (!configurations.is_empty()).then_some(0));
        let configuration = index
            .map(|index| configurations[index].clone())
            .unwrap_or_default();
        let configuration_select =
            cx.new(|cx| SelectState::new(configurations, index.map(IndexPath::new), window, cx));
        let signing_select = cx.new(|cx| {
            SelectState::new(SIGNING_STYLES.map(str::to_owned).to_vec(), None, window, cx)
        });
        cx.subscribe_in(
            &configuration_select,
            window,
            |this, _, event: &SelectEvent<Vec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(configuration)) = event {
                    this.configuration = configuration.clone();
                    this.sync_signing_select(window, cx);
                    cx.notify();
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &signing_select,
            window,
            |this, _, event: &SelectEvent<Vec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(style)) = event {
                    let configuration = this.configuration.clone();
                    this.save_setting(
                        this.target,
                        &configuration,
                        "CODE_SIGN_STYLE",
                        style,
                        window,
                        cx,
                    );
                    this.sync_signing_select(window, cx);
                }
            },
        )
        .detach();
        let team_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        cx.subscribe_in(
            &team_select,
            window,
            |this, _, event: &SelectEvent<SearchableVec<NamedChoice>>, window, cx| {
                let SelectEvent::Confirm(Some(team)) = event else {
                    return;
                };
                if team == CUSTOM_TEAM {
                    this.sync_team_select(window, cx);
                    this.edit("DEVELOPMENT_TEAM".into(), window, cx);
                } else {
                    let configuration = this.configuration.clone();
                    this.save_setting(
                        this.target,
                        &configuration,
                        "DEVELOPMENT_TEAM",
                        team,
                        window,
                        cx,
                    );
                    this.sync_team_select(window, cx);
                }
            },
        )
        .detach();
        let teams = cx.background_spawn(async { crate::signing_teams::installed() });
        cx.spawn_in(window, async move |editor, cx| {
            let teams = teams.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.installed_teams = teams;
                editor.sync_team_select(window, cx);
            });
        })
        .detach();
        Self {
            project,
            target: None,
            configuration,
            configuration_select,
            signing_select,
            team_select,
            installed_teams: BTreeMap::new(),
            section: Section::General,
            search,
            focus: cx.focus_handle(),
            error: None,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn select_target(
        &mut self,
        target: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.target = target;
        if target.is_none() && self.section == Section::Signing {
            self.section = Section::General;
        }
        let configs = self.project.configurations(target);
        if !configs.iter().any(|c| c.name == self.configuration) {
            self.configuration = configs.first().map(|c| c.name.clone()).unwrap_or_default();
        }
        let names = configs.iter().map(|config| config.name.clone()).collect();
        self.configuration_select.update(cx, |select, cx| {
            select.set_items(names, window, cx);
            select.set_selected_value(&self.configuration, window, cx);
        });
        self.sync_signing_select(window, cx);
        cx.notify();
    }

    fn sync_signing_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let style = self
            .project
            .setting(self.target, &self.configuration, "CODE_SIGN_STYLE");
        let index =
            style.and_then(|setting| SIGNING_STYLES.iter().position(|value| *value == setting.0));
        self.signing_select.update(cx, |select, cx| {
            select.set_selected_index(index.map(IndexPath::new), window, cx);
        });
        self.sync_team_select(window, cx);
    }

    fn sync_team_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self
            .project
            .setting(self.target, &self.configuration, "DEVELOPMENT_TEAM")
            .map(|setting| setting.0)
            .unwrap_or_default();
        let mut teams = self.installed_teams.clone();
        for config in self.project.configurations.iter().chain(
            self.project
                .targets
                .iter()
                .flat_map(|target| &target.configurations),
        ) {
            if let Some(id) = config
                .settings
                .get("DEVELOPMENT_TEAM")
                .filter(|id| !id.trim().is_empty())
            {
                teams.entry(id.clone()).or_default();
            }
        }
        let mut choices = vec![NamedChoice {
            id: String::new(),
            name: "None".into(),
        }];
        choices.extend(teams.into_iter().map(|(id, name)| {
            let title = if name.is_empty() {
                id.clone()
            } else {
                format!("{name} ({id})")
            };
            NamedChoice {
                id,
                name: title.into(),
            }
        }));
        choices.push(NamedChoice {
            id: CUSTOM_TEAM.into(),
            name: CUSTOM_TEAM.into(),
        });
        self.team_select.update(cx, |select, cx| {
            select.set_items(SearchableVec::new(choices), window, cx);
            select.set_selected_value(&current, window, cx);
        });
    }

    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match xcodeproj::load(&self.project.bundle) {
            Ok(project) => {
                let target_name = self
                    .target
                    .and_then(|i| self.project.targets.get(i))
                    .map(|t| t.name.clone());
                self.target = target_name
                    .and_then(|name| project.targets.iter().position(|t| t.name == name));
                self.project = project;
                self.error = None;
                self.select_target(self.target, window, cx);
                cx.emit(ProjectChanged);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.notify();
    }

    fn edit(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        let setting = self.project.setting(self.target, &self.configuration, &key);
        let structured = setting.as_ref().is_some_and(|s| s.2);
        let value = setting.map(|s| s.0).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        let first = Cell::new(true);
        let editor = cx.weak_entity();
        let target = self.target;
        let configuration = self.configuration.clone();
        let scope = target
            .and_then(|i| self.project.targets.get(i))
            .map(|t| t.name.as_str())
            .unwrap_or(&self.project.name);
        let description =
            format!("{scope} · {configuration}. Apply saves this configuration to the project.");
        window.open_alert_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                input.focus_handle(cx).focus(window, cx);
            }
            let (editor, input, key, configuration) = (
                editor.clone(),
                input.clone(),
                key.clone(),
                configuration.clone(),
            );
            dialog
                .title(key.clone())
                .description(description.clone())
                .confirm()
                .ok_text("Apply")
                .child(div().when(structured, |v| {
                    v.text_color(rgb(MUTED))
                        .child("Use JSON with quoted strings to edit this value.")
                }))
                .child(
                    Input::new(&input)
                        .id("setting-value")
                        .aria_label("Setting value"),
                )
                .on_ok(move |_, window, cx| {
                    let value = input.read(cx).value().to_string();
                    let _ = editor.update(cx, |this, cx| {
                        this.save_setting(target, &configuration, &key, &value, window, cx);
                    });
                    true
                })
        });
    }

    fn save_setting(
        &mut self,
        target: Option<usize>,
        configuration: &str,
        key: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.project.save_setting(target, configuration, key, value) {
            Ok(()) => {
                self.reload(window, cx);
                saved_toast(format!("Saved {key} · {configuration}"), window, cx);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.notify();
    }

    /// Saves a General page option in every configuration of the selection.
    fn save_everywhere(&mut self, key: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        match self.project.save_setting_everywhere(self.target, key, value) {
            Ok(()) => {
                self.reload(window, cx);
                saved_toast(format!("Saved {key} · all configurations"), window, cx);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.notify();
    }

    fn value(&self, key: &str) -> Option<String> {
        self.project
            .setting(self.target, &self.configuration, key)
            .map(|setting| setting.0)
    }

    fn signing(&self, cx: &Context<Self>) -> AnyElement {
        let mut content = div()
            .flex()
            .flex_col()
            .w_full()
            .child(
                div()
                    .px_4()
                    .pt_5()
                    .pb_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Signing"),
            )
            .child(
                div()
                    .px_4()
                    .py_2()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(rgb(0x30323a))
                    .child(div().w(px(220.)).text_size(px(12.)).child("Signing Style"))
                    .child(
                        div().w(px(160.)).flex_none().h(px(24.)).child(
                            Select::new(&self.signing_select)
                                .id("signing-style-select")
                                .accessibility_label("Signing Style")
                                .placeholder("Not set")
                                .small()
                                .disabled(self.configuration.is_empty()),
                        ),
                    ),
            );
        content = content.child(
            div()
                .px_4()
                .py_2()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .border_b_1()
                .border_color(rgb(0x30323a))
                .child(div().w(px(220.)).text_size(px(12.)).child("Team"))
                .child(
                    div().w(px(255.)).max_w_full().flex_none().h(px(24.)).child(
                        Select::new(&self.team_select)
                            .id("signing-team-select")
                            .accessibility_label("Team")
                            .placeholder("Choose a team")
                            .small()
                            .disabled(self.configuration.is_empty()),
                    ),
                ),
        );
        for (key, label) in [
            ("PRODUCT_BUNDLE_IDENTIFIER", "Bundle Identifier"),
            ("CODE_SIGN_IDENTITY", "Signing Certificate"),
            ("PROVISIONING_PROFILE_SPECIFIER", "Provisioning Profile"),
        ] {
            content = content.child(self.setting_row(key, label, cx));
        }
        content = content
            .child(
                div()
                    .px_4()
                    .pt_5()
                    .pb_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Capabilities"),
            )
            .child(self.setting_row("CODE_SIGN_ENTITLEMENTS", "Entitlements File", cx));
        if let Some(target) = self
            .target
            .and_then(|index| self.project.targets.get(index))
        {
            content = content.children(
                target
                    .capabilities
                    .iter()
                    .map(|name| div().px_4().py_2().text_size(px(12.)).child(name.clone())),
            );
        }
        content.into_any_element()
    }

    fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let mut sidebar = div()
            .id("project-targets")
            .overflow_y_scroll()
            .w(px(180.))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(rgb(EDGE))
            .bg(rgb(0x24252c))
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .px_2()
                    .py_2()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("PROJECT"),
            )
            .child(
                Button::new("project-scope")
                    .ghost()
                    .small()
                    .label(self.project.name.clone())
                    .icon(IconName::Hammer)
                    .selected(self.target.is_none())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.select_target(None, window, cx)),
                    ),
            )
            .child(
                div()
                    .px_2()
                    .pt_4()
                    .pb_2()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("TARGETS"),
            );
        for (index, target) in self.project.targets.iter().enumerate() {
            sidebar = sidebar.child(
                Button::new(("target", index))
                    .ghost()
                    .small()
                    .label(target.name.clone())
                    .icon(IconName::Layers)
                    .selected(self.target == Some(index))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_target(Some(index), window, cx)
                    })),
            );
        }
        sidebar
    }

    fn setting_row(&self, key: &str, label: &str, cx: &Context<Self>) -> impl IntoElement {
        let value = self.project.setting(self.target, &self.configuration, key);
        let inherited =
            self.target.is_some() && value.as_ref().is_some_and(|s| s.1 == Level::Project);
        let structured = value.as_ref().is_some_and(|s| s.2);
        let shown = value.map(|s| s.0).unwrap_or_else(|| "Not set".into());
        let key = key.to_owned();
        div()
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(rgb(0x30323a))
            .child(
                div()
                    .w(px(220.))
                    .flex_none()
                    .text_size(px(12.))
                    .child(label.to_owned()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family("Menlo")
                    .text_size(px(12.))
                    .child(shown),
            )
            .child(
                div()
                    .w(px(65.))
                    .flex_none()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(if inherited { "Project" } else { "" }),
            )
            .child(
                Button::new(SharedString::from(format!("edit-{key}")))
                    .ghost()
                    .xsmall()
                    .label("Edit")
                    .tooltip(if structured {
                        "Edit structured value"
                    } else {
                        "Edit this configuration"
                    })
                    .disabled(self.configuration.is_empty())
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.edit(key.clone(), window, cx)),
                    ),
            )
    }

    fn settings(&self, cx: &Context<Self>) -> AnyElement {
        let mut content = div().flex().flex_col().w_full();
        if self.section == Section::General && self.target.is_some() {
            return self.target_general(cx);
        }
        if self.section == Section::General {
            for (heading, fields) in [
                (
                    "Identity",
                    vec![
                        ("PRODUCT_NAME", "Product Name"),
                        ("PRODUCT_BUNDLE_IDENTIFIER", "Bundle Identifier"),
                        ("MARKETING_VERSION", "Version"),
                        ("CURRENT_PROJECT_VERSION", "Build"),
                    ],
                ),
                (
                    "Deployment",
                    vec![
                        ("SDKROOT", "Base SDK"),
                        ("IPHONEOS_DEPLOYMENT_TARGET", "iOS Deployment Target"),
                        ("MACOSX_DEPLOYMENT_TARGET", "macOS Deployment Target"),
                        ("TARGETED_DEVICE_FAMILY", "Device Family"),
                    ],
                ),
                ("Swift", vec![("SWIFT_VERSION", "Swift Language Version")]),
            ] {
                content = content.child(
                    div()
                        .px_4()
                        .pt_5()
                        .pb_2()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(heading),
                );
                for (key, label) in fields {
                    content = content.child(self.setting_row(key, label, cx));
                }
            }
        } else {
            let query = self.search.read(cx).value().to_lowercase();
            let keys = self
                .project
                .keys(self.target, &self.configuration)
                .into_iter()
                .filter(|key| {
                    query.is_empty()
                        || key.to_lowercase().contains(&query)
                        || self
                            .project
                            .setting(self.target, &self.configuration, key)
                            .is_some_and(|s| s.0.to_lowercase().contains(&query))
                })
                .collect::<Vec<_>>();
            if keys.is_empty() {
                content = content.child(
                    div()
                        .p_4()
                        .text_color(rgb(MUTED))
                        .child("No matching build settings"),
                );
            }
            for key in keys {
                content = content.child(self.setting_row(&key, &key, cx));
            }
        }
        content.into_any_element()
    }

    /// The target General page laid out like Xcode's: destinations, minimum
    /// deployments, identity and deployment info, each saved for every
    /// configuration.
    fn target_general(&self, cx: &Context<Self>) -> AnyElement {
        let heading = |title: &'static str| {
            div()
                .px_4()
                .pt_5()
                .pb_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title)
        };
        let row = || {
            div()
                .w_full()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(rgb(0x30323a))
        };
        let sdk = self.value("SDKROOT").unwrap_or_default();
        let ios = sdk.starts_with("iphone")
            || self
                .value("SUPPORTED_PLATFORMS")
                .is_some_and(|platforms| platforms.contains("iphone"));
        let mut content = div().flex().flex_col().w_full();

        content = content.child(heading("Supported Destinations")).child(
            row()
                .text_xs()
                .text_color(rgb(MUTED))
                .child(div().flex_1().child("Destination"))
                .child(div().w(px(80.)).child("SDK")),
        );
        if ios {
            let family = self
                .value("TARGETED_DEVICE_FAMILY")
                .unwrap_or_else(|| "1".into());
            let families = family
                .split(',')
                .map(str::trim)
                .map(str::to_owned)
                .collect::<Vec<_>>();
            for (id, icon, label, code) in [
                ("dest-iphone", IconName::Smartphone, "iPhone", "1"),
                ("dest-ipad", IconName::Tablet, "iPad", "2"),
            ] {
                let checked = families.iter().any(|f| f == code);
                let families = families.clone();
                content = content.child(
                    row()
                        .child(
                            Checkbox::new(id)
                                .checked(checked)
                                // Keep at least one device family.
                                .disabled(checked && families.len() == 1)
                                .on_click(cx.listener(move |this, on: &bool, window, cx| {
                                    let mut next = ["1", "2"]
                                        .into_iter()
                                        .filter(|f| {
                                            if *f == code { *on } else { families.iter().any(|x| x == f) }
                                        })
                                        .collect::<Vec<_>>();
                                    if next.is_empty() {
                                        next.push(code);
                                    }
                                    this.save_everywhere("TARGETED_DEVICE_FAMILY", &next.join(","), window, cx);
                                })),
                        )
                        .child(Icon::new(icon).size(px(14.)).text_color(rgb(0x9cb8ff)))
                        .child(div().flex_1().child(label))
                        .child(div().w(px(80.)).text_color(rgb(MUTED)).child("iOS")),
                );
            }
            for (id, icon, label, key) in [
                ("dest-mac", IconName::Laptop, "Mac (Designed for iPad)", "SUPPORTS_MAC_DESIGNED_FOR_IPHONE_IPAD"),
                ("dest-vision", IconName::Scan, "Apple Vision (Designed for iPad)", "SUPPORTS_XR_DESIGNED_FOR_IPHONE_IPAD"),
            ] {
                // Xcode treats a missing value as supported.
                let checked = self.value(key).is_none_or(|value| value != "NO");
                content = content.child(
                    row()
                        .child(Checkbox::new(id).checked(checked).on_click(cx.listener(
                            move |this, on: &bool, window, cx| {
                                this.save_everywhere(key, if *on { "YES" } else { "NO" }, window, cx)
                            },
                        )))
                        .child(Icon::new(icon).size(px(14.)).text_color(rgb(0x9cb8ff)))
                        .child(div().flex_1().child(label))
                        .child(div().w(px(80.)).text_color(rgb(MUTED)).child("iOS")),
                );
            }
        } else {
            content = content.child(
                row()
                    .child(Icon::new(IconName::Laptop).size(px(14.)).text_color(rgb(0x9cb8ff)))
                    .child(div().flex_1().child("Mac"))
                    .child(div().w(px(80.)).text_color(rgb(MUTED)).child("macOS")),
            );
        }

        content = content.child(heading("Minimum Deployments")).child(if ios {
            self.setting_row("IPHONEOS_DEPLOYMENT_TARGET", "iOS", cx).into_any_element()
        } else {
            self.setting_row("MACOSX_DEPLOYMENT_TARGET", "macOS", cx).into_any_element()
        });

        content = content.child(heading("Identity"));
        for (key, label) in [
            ("INFOPLIST_KEY_LSApplicationCategoryType", "App Category"),
            ("INFOPLIST_KEY_CFBundleDisplayName", "Display Name"),
            ("PRODUCT_BUNDLE_IDENTIFIER", "Bundle Identifier"),
            ("MARKETING_VERSION", "Version"),
            ("CURRENT_PROJECT_VERSION", "Build"),
        ] {
            content = content.child(self.setting_row(key, label, cx));
        }

        if ios {
            content = content.child(heading("Deployment Info"));
            for (device, key) in [
                ("iPhone Orientation", "INFOPLIST_KEY_UISupportedInterfaceOrientations_iPhone"),
                ("iPad Orientation", "INFOPLIST_KEY_UISupportedInterfaceOrientations_iPad"),
            ] {
                let current = self
                    .value(key)
                    .unwrap_or_default()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                let mut options = div().flex().flex_wrap().gap_x_4().gap_y_1();
                for (value, label) in [
                    ("UIInterfaceOrientationPortrait", "Portrait"),
                    ("UIInterfaceOrientationPortraitUpsideDown", "Upside Down"),
                    ("UIInterfaceOrientationLandscapeLeft", "Landscape Left"),
                    ("UIInterfaceOrientationLandscapeRight", "Landscape Right"),
                ] {
                    let checked = current.iter().any(|item| item == value);
                    let current = current.clone();
                    options = options.child(
                        Checkbox::new(SharedString::from(format!("{key}-{value}")))
                            .label(label)
                            .checked(checked)
                            .on_click(cx.listener(move |this, on: &bool, window, cx| {
                                let mut next = current.clone();
                                next.retain(|item| item != value);
                                if *on {
                                    next.push(value.to_owned());
                                }
                                this.save_everywhere(key, &next.join(" "), window, cx);
                            })),
                    );
                }
                content = content.child(
                    row()
                        .items_start()
                        .child(div().w(px(220.)).flex_none().text_size(px(12.)).child(device))
                        .child(options),
                );
            }
            content = content.child(self.setting_row("INFOPLIST_KEY_UIStatusBarStyle", "Status Bar Style", cx));
            for (id, key, label) in [
                ("status-hidden", "INFOPLIST_KEY_UIStatusBarHidden", "Hide during application launch"),
                ("full-screen", "INFOPLIST_KEY_UIRequiresFullScreen", "Requires full screen"),
            ] {
                let checked = self.value(key).is_some_and(|value| value == "YES");
                content = content.child(
                    row()
                        .child(div().w(px(220.)).flex_none())
                        .child(Checkbox::new(id).label(label).checked(checked).on_click(
                            cx.listener(move |this, on: &bool, window, cx| {
                                this.save_everywhere(key, if *on { "YES" } else { "NO" }, window, cx)
                            }),
                        )),
                );
            }
        }

        content = content
            .child(heading("Swift"))
            .child(self.setting_row("SWIFT_VERSION", "Swift Language Version", cx));
        content.into_any_element()
    }

    fn change_phase_file(
        &mut self,
        target: usize,
        phase: usize,
        id: &str,
        add: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.project.update_phase_file(target, phase, id, add) {
            Ok(()) => {
                self.reload(window, cx);
                saved_toast("Build phase updated", window, cx);
            }
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    fn choose_phase_file(
        &mut self,
        target: usize,
        phase: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let candidates = match self.project.phase_candidates(target, phase) {
            Ok(candidates) => candidates,
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        if candidates.is_empty() {
            window.open_alert_dialog(cx, |dialog, _, _| {
                dialog
                    .title("Add Project File")
                    .description("No eligible project files are available for this phase.")
            });
            return;
        }
        let items: Vec<NamedChoice> = candidates
            .into_iter()
            .map(|(id, name)| NamedChoice {
                id,
                name: name.into(),
            })
            .collect();
        let files = cx.new(|cx| {
            SelectState::new(SearchableVec::new(items), None, window, cx).searchable(true)
        });
        let editor = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (files, editor) = (files.clone(), editor.clone());
            dialog
                .title("Add Project File")
                .confirm()
                .ok_text("Add to Phase")
                .child(
                    div().w_full().h(px(32.)).child(
                        Select::new(&files)
                            .id("phase-file-select")
                            .accessibility_label("Project File")
                            .placeholder("Choose a file"),
                    ),
                )
                .on_ok(move |_, window, cx| {
                    let Some(id): Option<String> = files.read(cx).selected_value().cloned() else {
                        return false;
                    };
                    let _ = editor.update(cx, |editor, cx| {
                        editor.change_phase_file(target, phase, &id, true, window, cx)
                    });
                    true
                })
        });
    }

    fn phases(&self, cx: &Context<Self>) -> AnyElement {
        let mut content = div().p_4().flex().flex_col().gap_3();
        let Some((target_index, target)) = self
            .target
            .and_then(|i| Some((i, self.project.targets.get(i)?)))
        else {
            return content
                .child("Select a target to view its build phases.")
                .into_any_element();
        };
        if target.phases.is_empty() {
            content = content.child("This target has no build phases.");
        }
        for (index, phase) in target.phases.iter().enumerate() {
            let header = div()
                .px_3()
                .py_2()
                .bg(rgb(0x282a32))
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("{} ({})", phase.name, phase.files.len())),
                )
                .when(phase.accepts_files(), |header| {
                    header.child(
                        Button::new(("phase-add", index))
                            .ghost()
                            .xsmall()
                            .label("Add File")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_phase_file(target_index, index, window, cx)
                            })),
                    )
                });
            let rows = phase.files.iter().map(|file| {
                let id = file.id.clone();
                div()
                    .px_3()
                    .py_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(file.name.clone()))
                    .child(
                        Button::new(SharedString::from(format!("phase-{index}-remove-{id}")))
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip(format!("Remove {} from phase", file.name))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change_phase_file(target_index, index, &id, false, window, cx)
                            })),
                    )
            });
            content = content.child(
                div()
                    .border_1()
                    .border_color(rgb(EDGE))
                    .rounded_md()
                    .child(header)
                    .children(rows)
                    .when(phase.files.is_empty(), |v| {
                        v.child(
                            div()
                                .px_3()
                                .py_2()
                                .text_color(rgb(MUTED))
                                .child("No file entries"),
                        )
                    }),
            );
        }
        content.into_any_element()
    }
}

impl Render for ProjectEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let target = self.target.and_then(|i| self.project.targets.get(i));
        let title = target
            .map(|t| t.name.clone())
            .unwrap_or_else(|| self.project.name.clone());
        let subtitle = target
            .map(|t| {
                t.product_type
                    .strip_prefix("com.apple.product-type.")
                    .unwrap_or(&t.product_type)
                    .to_owned()
            })
            .unwrap_or_else(|| "Project settings".into());
        let mut sections = bar().px_3().py_2().h_auto().flex_wrap().gap_1();
        for (id, section, label) in [
            ("general", Section::General, "General"),
            ("signing", Section::Signing, "Signing & Capabilities"),
            ("settings", Section::Settings, "Build Settings"),
            ("phases", Section::Phases, "Build Phases"),
        ] {
            if section == Section::Signing && target.is_none() {
                continue;
            }
            sections = sections.child(
                Button::new(id)
                    .ghost()
                    .small()
                    .label(label)
                    .selected(self.section == section)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.section = section;
                        cx.notify();
                    })),
            );
        }
        let configurations = bar()
            .px_4()
            .h(px(40.))
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Configuration"),
            )
            .child(
                div().w(px(160.)).flex_none().h(px(24.)).child(
                    Select::new(&self.configuration_select)
                        .id("configuration-select")
                        .accessibility_label("Configuration")
                        .placeholder("No configurations")
                        .small()
                        .disabled(self.configuration.is_empty()),
                ),
            );
        div().size_full().track_focus(&self.focus).flex().bg(rgb(EDITOR_BG))
            .child(self.sidebar(cx))
            .child(div().flex_1().min_w_0().flex().flex_col()
                .child(div().px_4().py_3().flex().items_center().gap_3()
                    .child(div().flex_1().child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(div().text_xs().text_color(rgb(MUTED)).child(subtitle)))
                    .child(Button::new("reload-project").ghost().small().icon(IconName::RefreshCw).label("Reload")
                        .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx)))))
                .child(sections)
                .when(self.section != Section::Phases, |v| v.child(configurations))
                .when(self.section == Section::Settings, |v| v.child(div().px_4().py_2().child(Input::new(&self.search).id("settings-filter").aria_label("Filter build settings"))))
                .when_some(self.error.clone(), |v, error| v.child(div().px_4().py_2().bg(rgb(0x512e34)).child(error)))
                .child(div().id("project-settings-scroll").flex_1().min_h_0().overflow_y_scroll()
                    .child(match self.section {
                        Section::Phases => self.phases(cx),
                        Section::Signing => self.signing(cx),
                        Section::General | Section::Settings => self.settings(cx),
                    }))
                .child(div().px_4().py_2().border_t_1().border_color(rgb(EDGE)).text_xs().text_color(rgb(MUTED))
                    .child("Values from project.pbxproj · xcconfig and SDK defaults are not expanded")))
    }
}

fn saved_toast(message: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    window.push_notification(
        Notification::success(message).placement(Anchor::BottomRight),
        cx,
    );
}
