use crate::{DIVIDER, MUTED, Workspace, bar};
use gpui_kit::{
    base::{ResizeHandleRenderer, ResizeHandleState},
    component::button::Button,
    prelude::*,
    *,
};
use std::{path::PathBuf, rc::Rc};

/// A compiler diagnostic line such as `/path/File.swift:12:5: error: message`.
#[derive(Debug, PartialEq)]
pub struct Diagnostic<'a> {
    pub path: &'a str,
    pub line: u32,
    pub column: u32,
    pub severity: &'a str,
}

pub fn parse_diagnostic(text: &str) -> Option<Diagnostic<'_>> {
    if !text.starts_with('/') {
        return None;
    }
    for severity in ["error", "warning", "note"] {
        let marker = format!(": {severity}: ");
        let Some(end) = text.find(&marker) else {
            continue;
        };
        let mut parts = text[..end].rsplitn(3, ':');
        let column = parts.next()?.parse().ok()?;
        let line = parts.next()?.parse().ok()?;
        let path = parts.next()?;
        return Some(Diagnostic {
            path,
            line,
            column,
            severity,
        });
    }
    None
}

fn output_lines(output: &str, project: WeakEntity<crate::navigator::Project>) -> Vec<AnyElement> {
    let mut elements = Vec::new();
    let mut plain = String::new();
    let flush = |plain: &mut String, elements: &mut Vec<AnyElement>| {
        if !plain.is_empty() {
            let text = std::mem::take(plain);
            elements.push(div().child(text.trim_end().to_owned()).into_any_element());
        }
    };
    for (index, line) in output.lines().enumerate() {
        let Some(diagnostic) = parse_diagnostic(line) else {
            plain.push_str(line);
            plain.push('\n');
            continue;
        };
        flush(&mut plain, &mut elements);
        let color = match diagnostic.severity {
            "error" => 0xff8f8f,
            "warning" => 0xf2c46d,
            _ => 0x9cb8ff,
        };
        let (path, line_number, column) = (
            PathBuf::from(diagnostic.path),
            diagnostic.line,
            diagnostic.column,
        );
        let project = project.clone();
        elements.push(
            div()
                .id(("diagnostic", index))
                .text_color(rgb(color))
                .cursor_pointer()
                .rounded_sm()
                .hover(|row| row.bg(rgb(0x2a2d38)))
                .on_click(move |_, window, cx| {
                    let _ = project.update(cx, |project, cx| {
                        project.open_location(path.clone(), line_number, column, window, cx)
                    });
                })
                .child(line.to_owned())
                .into_any_element(),
        );
    }
    flush(&mut plain, &mut elements);
    elements
}

pub fn divider_appearance() -> ResizeHandleRenderer {
    Rc::new(|handle, _, _| {
        let (rail, grip, length) = match handle.state() {
            ResizeHandleState::Idle => (DIVIDER, DIVIDER, px(22.)),
            ResizeHandleState::Hovered => (0x7599d8, 0xa6c5ff, px(30.)),
            ResizeHandleState::Pressed | ResizeHandleState::Dragging => {
                (0x91b9ff, 0xc0d7ff, px(36.))
            }
        };
        let line = div().flex_none().flex().bg(rgb(rail));
        let grip = div().flex_none().rounded_full().bg(rgb(grip));
        Some(
            match handle.axis() {
                Axis::Horizontal => line
                    .w(px(1.))
                    .h_full()
                    .items_center()
                    .child(grip.w(px(3.)).h(length).ml(-px(1.))),
                Axis::Vertical => line
                    .w_full()
                    .h(px(1.))
                    .justify_center()
                    .items_start()
                    .child(grip.w(length).h(px(3.)).mt(-px(1.))),
            }
            .into_any_element(),
        )
    })
}

pub fn console(document: Option<&Entity<Workspace>>, cx: &App) -> impl IntoElement {
    let state = document.map(|doc| doc.read(cx));
    let output = state
        .map(|doc| doc.build_output.clone())
        .filter(|output| !output.is_empty());
    let toolbar = bar()
        .h(px(32.))
        .px_3()
        .gap_2()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child("Build Console"),
        )
        .when_some(state, |bar, document| {
            bar.child(
                div().min_w_0().truncate().text_color(rgb(MUTED)).child(
                    document
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                ),
            )
        });
    let id = document.map_or(ElementId::Name("build-output".into()), |doc| {
        ElementId::from(("build-output", doc.entity_id()))
    });
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(rgb(0x191a20))
        .child(toolbar)
        .child(
            div()
                .id(id)
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_scroll()
                .px_3()
                .py_2()
                .when_some(output.clone().zip(state), |view, (output, doc)| {
                    view.child(
                        div()
                            .font_family("Menlo")
                            .text_size(px(12.))
                            .children(output_lines(&output, doc.project.clone())),
                    )
                })
                .when(output.is_none(), |view| {
                    view.text_color(rgb(MUTED))
                        .child("Build output appears here after running a preview.")
                }),
        )
}

pub fn status_bar(
    document: Option<&Entity<Workspace>>,
    project_name: Option<&str>,
    left: Button,
    right: impl IntoElement,
    cx: &App,
) -> impl IntoElement {
    let info = div()
        .flex()
        .flex_1()
        .items_center()
        .min_w_0()
        .gap_3()
        .overflow_hidden();
    let info = if let Some(doc) = document.map(|doc| doc.read(cx)) {
        let save_status = doc.save_error.clone().unwrap_or_else(|| {
            if doc.read_only {
                "Read only".into()
            } else if doc.is_dirty(cx) {
                "Unsaved".into()
            } else {
                "Saved".into()
            }
        });
        info.child(div().min_w_0().truncate().child(save_status))
            .child(div().flex_none().child(format!(
                "{} lines",
                doc.editor.read(cx).value().lines().count()
            )))
            .child(div().flex_1())
            .child(div().min_w_0().truncate().child(doc.lsp_status.clone()))
    } else {
        info.child(
            project_name
                .map(|name| format!("Project Settings · {name}"))
                .unwrap_or_else(|| "No file selected".into()),
        )
    };
    bar()
        .id("workspace-status")
        .w_full()
        .h(px(28.))
        .px_1()
        .gap_2()
        .border_b_0()
        .border_t_1()
        .text_size(px(12.))
        .text_color(rgb(MUTED))
        .child(div().flex_none().child(left))
        .child(info)
        .child(div().flex_none().child(right))
}

#[cfg(test)]
mod tests {
    use super::{Diagnostic, parse_diagnostic};

    #[test]
    fn parses_compiler_diagnostics() {
        assert_eq!(
            parse_diagnostic("/tmp/My View.swift:12:5: error: cannot find 'X' in scope"),
            Some(Diagnostic {
                path: "/tmp/My View.swift",
                line: 12,
                column: 5,
                severity: "error",
            })
        );
        assert_eq!(parse_diagnostic("$ xcrun swiftc"), None);
        assert_eq!(parse_diagnostic("/tmp/a.swift: error: no line"), None);
    }
}
