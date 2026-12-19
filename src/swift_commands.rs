use crate::{Workspace, navigator::Project, swift_lsp};
use gpui_kit::{
    component::{
        WindowExt,
        input::{Input, InputState, RopeExt},
    },
    prelude::*,
    *,
};
use lsp_types::{
    DocumentSymbol, DocumentSymbolResponse, Location, ShowDocumentParams, Uri, WorkspaceEdit,
};
use serde_json::{Value, json};
use std::cell::Cell;

#[derive(Clone, Copy)]
pub enum Lookup {
    References,
    Symbols,
    Signature,
}

impl Workspace {
    pub fn swift_lookup(&mut self, kind: Lookup, window: &Window, cx: &mut Context<Self>) {
        let Some(session) = self.lsp.as_ref() else {
            return;
        };
        let editor = self.editor.read(cx);
        let position = swift_lsp::wire_position(
            editor.text(),
            editor.text().position_to_offset(&editor.cursor_position()),
        );
        let source = editor.value();
        let (method, title, params) = match kind {
            Lookup::References => (
                "textDocument/references",
                "Swift references",
                json!({"position": position, "context": {"includeDeclaration": true}}),
            ),
            Lookup::Symbols => (
                "textDocument/documentSymbol",
                "Swift document symbols",
                json!({}),
            ),
            Lookup::Signature => (
                "textDocument/signatureHelp",
                "Swift signatures",
                json!({"position": position}),
            ),
        };
        let task = session.request::<Value>(&source, method, params, cx);
        let uri = session.uri().to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.editor.read(cx).value() != source {
                    return;
                }
                let result = result.and_then(|value| lookup_results(kind, value, &uri));
                match result {
                    Ok(rows) => this.show_swift_results(title, rows, window, cx),
                    Err(error) => {
                        this.lsp_status = error.to_string();
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn show_swift_results(
        &self,
        title: &'static str,
        rows: Vec<(String, Option<Location>)>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let editor = self.editor.clone();
        let project = self.project.clone();
        let same_uri = self.lsp.as_ref().map(|session| session.uri().to_owned());
        window.open_dialog(cx, move |dialog, _, _| {
            let mut list = div()
                .id("swift-results")
                .max_h(px(380.))
                .overflow_y_scroll()
                .flex()
                .flex_col();
            if rows.is_empty() {
                list = list.child("No results");
            }
            for (index, (label, location)) in rows.iter().enumerate() {
                let row = div().px_2().py_1().child(label.clone());
                list = if let Some(location) = location {
                    let location = location.clone();
                    let editor = editor.clone();
                    let same_uri = same_uri.clone();
                    let project = project.clone();
                    list.child(
                        row.id(index)
                            .cursor_pointer()
                            .hover(|row| row.bg(rgb(0x353741)))
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                if same_uri.as_deref() == Some(location.uri.as_str()) {
                                    editor.update(cx, |editor, cx| {
                                        let position =
                                            swift_lsp::editor_range(editor.text(), location.range)
                                                .start;
                                        editor.set_cursor_position(position, window, cx);
                                    });
                                } else {
                                    Project::open_definition(
                                        &project,
                                        &ShowDocumentParams {
                                            uri: location.uri.clone(),
                                            external: None,
                                            take_focus: Some(true),
                                            selection: Some(location.range),
                                        },
                                        window,
                                        cx,
                                    );
                                }
                            }),
                    )
                } else {
                    list.child(row)
                };
            }
            dialog.title(title).w(px(580.)).child(list)
        });
    }

    pub fn workspace_symbols(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self
            .lsp
            .as_ref()
            .filter(|session| session.supports("workspaceSymbolProvider"))
            .cloned()
        else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Symbol name"));
        let initial_focus = Cell::new(true);
        let workspace = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, window, cx| {
            if initial_focus.replace(false) {
                input.focus_handle(cx).focus(window, cx);
            }
            let (session, input, workspace) = (session.clone(), input.clone(), workspace.clone());
            dialog
                .title("Find Swift symbol")
                .confirm()
                .child(Input::new(&input))
                .on_ok(move |_, window, cx| {
                    let query = input.read(cx).value();
                    if query.trim().is_empty() {
                        return false;
                    }
                    let task = session.workspace_symbols(query.trim(), cx);
                    let workspace = workspace.clone();
                    window
                        .spawn(cx, async move |cx| {
                            let results = task.await;
                            let _ = workspace.update_in(cx, |this, window, cx| match results {
                                Ok(symbols) => {
                                    let rows = symbols
                                        .into_iter()
                                        .map(|symbol| {
                                            let label = match symbol.container_name {
                                                Some(container) => {
                                                    format!("{}  ·  {}", symbol.name, container)
                                                }
                                                None => symbol.name,
                                            };
                                            (label, Some(symbol.location))
                                        })
                                        .collect();
                                    this.show_swift_results(
                                        "Swift workspace symbols",
                                        rows,
                                        window,
                                        cx,
                                    );
                                }
                                Err(error) => {
                                    this.lsp_status = error.to_string();
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                    true
                })
        });
    }

    pub fn rename_swift(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self
            .lsp
            .as_ref()
            .filter(|session| session.supports("renameProvider"))
            .cloned()
        else {
            return;
        };
        let editor = self.editor.read(cx);
        let position = swift_lsp::wire_position(
            editor.text(),
            editor.text().position_to_offset(&editor.cursor_position()),
        );
        let source = editor.value();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("New symbol name"));
        let initial_focus = Cell::new(true);
        let workspace = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, window, cx| {
            if initial_focus.replace(false) {
                input.focus_handle(cx).focus(window, cx);
            }
            let (workspace, session, source, input) = (
                workspace.clone(),
                session.clone(),
                source.clone(),
                input.clone(),
            );
            dialog
                .title("Rename Swift symbol")
                .confirm()
                .child(Input::new(&input))
                .on_ok(move |_, window, cx| {
                    let name = input.read(cx).value();
                    if name.trim().is_empty() {
                        return false;
                    }
                    let Ok(task) = workspace.update(cx, |this, cx| {
                        (this.editor.read(cx).value() == source).then(|| {
                            session.request::<Option<WorkspaceEdit>>(
                                &source,
                                "textDocument/rename",
                                json!({"position":position, "newName": name.trim()}),
                                cx,
                            )
                        })
                    }) else {
                        return true;
                    };
                    let Some(task) = task else {
                        return true;
                    };
                    let (source, session, workspace) =
                        (source.clone(), session.clone(), workspace.clone());
                    window
                        .spawn(cx, async move |cx| {
                            let result = task.await;
                            let _ = workspace.update_in(cx, |this, window, cx| {
                                if this.editor.read(cx).value() != source {
                                    return;
                                }
                                let result = result.and_then(|edit| {
                                    let edit = edit.ok_or_else(|| {
                                        anyhow::anyhow!("No rename edits returned")
                                    })?;
                                    let edits = swift_lsp::local_edits(&edit, session.uri())?;
                                    this.editor.update(cx, |editor, cx| {
                                        swift_lsp::apply_edits(editor, edits, window, cx)
                                    })
                                });
                                this.lsp_status = match result {
                                    Ok(()) => "Swift symbol renamed".into(),
                                    Err(error) => error.to_string(),
                                };
                                cx.notify();
                            });
                        })
                        .detach();
                    true
                })
        });
    }
}

fn lookup_results(
    kind: Lookup,
    value: Value,
    uri: &str,
) -> anyhow::Result<Vec<(String, Option<Location>)>> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    match kind {
        Lookup::References => {
            let locations: Vec<Location> = serde_json::from_value(value)?;
            Ok(locations
                .into_iter()
                .map(|location| {
                    let file = url::Url::parse(location.uri.as_str())
                        .ok()
                        .and_then(|uri| uri.to_file_path().ok());
                    let name = file
                        .as_deref()
                        .and_then(std::path::Path::file_name)
                        .and_then(std::ffi::OsStr::to_str)
                        .unwrap_or(location.uri.as_str());
                    (
                        format!(
                            "{}  ·  {}:{}",
                            name,
                            location.range.start.line + 1,
                            location.range.start.character + 1
                        ),
                        Some(location),
                    )
                })
                .collect())
        }
        Lookup::Signature => {
            let help: lsp_types::SignatureHelp = serde_json::from_value(value)?;
            Ok(help
                .signatures
                .into_iter()
                .map(|signature| (signature.label, None))
                .collect())
        }
        Lookup::Symbols => {
            let symbols: DocumentSymbolResponse = serde_json::from_value(value)?;
            let mut rows = Vec::new();
            match symbols {
                DocumentSymbolResponse::Flat(symbols) => rows.extend(
                    symbols
                        .into_iter()
                        .map(|symbol| (symbol.name, Some(symbol.location))),
                ),
                DocumentSymbolResponse::Nested(symbols) => {
                    fn flatten(
                        symbols: Vec<DocumentSymbol>,
                        uri: &Uri,
                        depth: usize,
                        rows: &mut Vec<(String, Option<Location>)>,
                    ) {
                        for symbol in symbols {
                            rows.push((
                                format!("{}{}", "  ".repeat(depth), symbol.name),
                                Some(Location::new(uri.clone(), symbol.selection_range)),
                            ));
                            flatten(symbol.children.unwrap_or_default(), uri, depth + 1, rows);
                        }
                    }
                    flatten(symbols, &uri.parse()?, 0, &mut rows);
                }
            }
            Ok(rows)
        }
    }
}
