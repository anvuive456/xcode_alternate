pub mod build_settings;
mod hover;
mod rpc;

use anyhow::{Context as _, Result, bail};
use gpui_kit::component::input::{
    CodeActionProvider, CompletionProvider, DefinitionProvider, DocumentColorProvider,
    DocumentRangeSemanticTokensProvider, EditorState, HoverProvider, InlayHintProvider, Rope,
    RopeExt,
};
use gpui_kit::{prelude::*, *};
use lsp_types::{Position, *};
use rpc::Rpc;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
};
use url::Url;

pub struct Session {
    rpc: Rpc,
    uri: String,
    document: RefCell<(i32, String)>,
    pub capabilities: Value,
    diagnostics: RefCell<Vec<Diagnostic>>,
    /// The build settings SourceKit-LSP was started with.
    pub settings: build_settings::Settings,
}

/// The build settings a session for `path` starts with. Reads the project
/// from disk, so call it off the main thread.
pub fn settings(path: &Path) -> build_settings::Settings {
    let detected = build_system_root(path);
    let root = detected.clone().unwrap_or_else(|| workspace_root(path));
    build_settings::for_file(path, root, detected.is_some())
}

pub fn workspace_root(path: &Path) -> PathBuf {
    build_system_root(path).unwrap_or_else(|| path.parent().unwrap_or(Path::new("/")).to_path_buf())
}

/// The nearest folder with a configuration SourceKit-LSP reads by itself.
fn build_system_root(path: &Path) -> Option<PathBuf> {
    let parent = path.parent().unwrap_or(Path::new("/"));
    parent
        .ancestors()
        .find(|dir| {
            [
                "buildServer.json",
                ".bsp",
                "Package.swift",
                "compile_commands.json",
                "compile_flags.txt",
            ]
            .iter()
            .any(|name| dir.join(name).exists())
        })
        .map(Path::to_path_buf)
}

pub fn file_uri(path: &Path) -> Result<String> {
    Ok(Url::from_file_path(path)
        .map_err(|_| anyhow::anyhow!("Invalid Swift file path"))?
        .into())
}

impl Session {
    pub async fn start(
        path: PathBuf,
        source: String,
        executor: BackgroundExecutor,
    ) -> Result<(Rc<Self>, futures::channel::mpsc::UnboundedReceiver<Value>)> {
        let uri = file_uri(&path)?;
        let settings = {
            let path = path.clone();
            executor.spawn(async move { settings(&path) }).await
        };
        let root = settings.root.clone();
        let root_uri = file_uri(&root)?;
        let (rpc, events) = Rpc::start(&root, &settings.arguments)?;
        let result = rpc.request("initialize", json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "workspaceFolders": [{"uri": root_uri, "name": root.file_name().unwrap_or_default().to_string_lossy()}],
            "capabilities": {
                "general": {"positionEncodings": ["utf-16"]},
                "workspace": {"configuration": true, "workspaceFolders": true,
                    "workspaceEdit": {"documentChanges": true}},
                "textDocument": {
                    "completion": {"completionItem": {"documentationFormat": ["markdown", "plaintext"]}},
                    "definition": {"linkSupport": true},
                    "hover": {"contentFormat": ["markdown", "plaintext"]},
                    "publishDiagnostics": {"versionSupport": true},
                    "diagnostic": {"relatedDocumentSupport": false},
                    "codeAction": {"codeActionLiteralSupport": {"codeActionKind": {
                        "valueSet": ["quickfix", "refactor", "source"]
                    }}},
                    "semanticTokens": {"requests": {"range": true}, "formats": ["relative"],
                        "tokenTypes": ["namespace","type","class","enum","interface","struct","typeParameter",
                            "parameter","variable","property","enumMember","function","method","macro",
                            "keyword","comment","string","number","operator","decorator"],
                        "tokenModifiers": ["declaration","definition","readonly","static","deprecated","defaultLibrary"]},
                    "inlayHint": {},
                    "colorProvider": {}
                }
            }
        }), &executor).await.context("SourceKit-LSP initialization failed")?;
        let capabilities = result["capabilities"].clone();
        if capabilities["positionEncoding"]
            .as_str()
            .is_some_and(|value| value != "utf-16")
        {
            bail!("SourceKit-LSP did not negotiate UTF-16");
        }
        rpc.notify("initialized", json!({}));
        rpc.notify(
            "textDocument/didOpen",
            json!({"textDocument": {
                "uri": uri, "languageId": "swift", "version": 1, "text": source
            }}),
        );
        Ok((
            Rc::new(Self {
                rpc,
                uri,
                document: RefCell::new((1, source)),
                capabilities,
                diagnostics: RefCell::default(),
                settings,
            }),
            events,
        ))
    }

    pub fn sync(&self, text: &str) -> i32 {
        let mut doc = self.document.borrow_mut();
        if doc.1 != text {
            doc.0 += 1;
            self.diagnostics.borrow_mut().clear();
            let sync = &self.capabilities["textDocumentSync"];
            let kind = sync.as_u64().or_else(|| sync["change"].as_u64());
            let change = if kind == Some(2) {
                let mut lines = doc.1.split('\n');
                let last = lines.next_back().unwrap_or("");
                json!({"range":{"start":{"line":0,"character":0},
                    "end":{"line":lines.count(),"character":last.encode_utf16().count()}},"text": text})
            } else {
                json!({"text":text})
            };
            self.rpc.notify(
                "textDocument/didChange",
                json!({
                    "textDocument":{"uri":self.uri,"version":doc.0},"contentChanges":[change]
                }),
            );
            doc.1 = text.to_owned();
        }
        doc.0
    }

    pub fn save(&self, text: &str) {
        self.sync(text);
        let options = &self.capabilities["textDocumentSync"]["save"];
        if options == &Value::Bool(true) || options.is_object() {
            let mut params = json!({"textDocument": {"uri": self.uri}});
            if options["includeText"] == true {
                params["text"] = json!(text);
            }
            self.rpc.notify("textDocument/didSave", params);
        }
    }

    pub fn supports(&self, capability: &str) -> bool {
        !matches!(
            self.capabilities[capability],
            Value::Null | Value::Bool(false)
        )
    }

    pub fn request<T: DeserializeOwned + Send + 'static>(
        &self,
        source: &str,
        method: &str,
        mut params: Value,
        cx: &App,
    ) -> Task<Result<T>> {
        self.sync(source);
        params["textDocument"] = json!({"uri": self.uri});
        let response = self.rpc.request(method, params, cx.background_executor());
        cx.background_executor()
            .spawn(async move { Ok(serde_json::from_value(response.await?)?) })
    }

    pub fn workspace_symbols(&self, query: &str, cx: &App) -> Task<Result<Vec<SymbolInformation>>> {
        let response = self.rpc.request(
            "workspace/symbol",
            json!({"query": query}),
            cx.background_executor(),
        );
        cx.background_executor().spawn(async move {
            let symbols: Option<Vec<SymbolInformation>> = serde_json::from_value(response.await?)?;
            Ok(symbols.unwrap_or_default())
        })
    }

    pub fn published(&self, message: &Value) -> Option<Vec<Diagnostic>> {
        let params = &message["params"];
        if message["method"] != "textDocument/publishDiagnostics"
            || params["uri"] != self.uri
            || params["version"]
                .as_i64()
                .is_some_and(|v| v != self.document.borrow().0 as i64)
        {
            return None;
        }
        serde_json::from_value(params["diagnostics"].clone()).ok()
    }

    pub fn show_diagnostics(
        &self,
        diagnostics: Vec<Diagnostic>,
        editor: &Entity<EditorState>,
        cx: &mut App,
    ) {
        editor.update(cx, |editor, cx| {
            let visible: Vec<_> = diagnostics
                .iter()
                .cloned()
                .map(|mut item| {
                    item.range = editor_range(editor.text(), item.range);
                    item
                })
                .collect();
            if let Some(set) = editor.diagnostics_mut() {
                set.clear();
                set.extend(visible);
            }
            cx.notify();
        });
        *self.diagnostics.borrow_mut() = diagnostics;
    }

    pub fn uri(&self) -> &str {
        &self.uri
    }

    pub fn is_current_file(&self, uri: &Uri) -> bool {
        uri.as_str() == self.uri
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.rpc.notify(
            "textDocument/didClose",
            json!({"textDocument": {"uri": self.uri}}),
        );
    }
}

impl CompletionProvider for Session {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let response = self.request::<Option<CompletionResponse>>(
            &text.to_string(),
            "textDocument/completion",
            json!({"position":wire_position(text, offset),"context":trigger}),
            cx,
        );
        let text = text.clone();
        cx.background_executor().spawn(async move {
            let mut response = response
                .await?
                .unwrap_or(CompletionResponse::Array(Vec::new()));
            let items = match &mut response {
                CompletionResponse::Array(items) => items,
                CompletionResponse::List(list) => &mut list.items,
            };
            for item in items {
                // Apple's documentation embeds images that the popup cannot show.
                item.documentation = item.documentation.take().map(hover::completion_documentation);
                if let Some(edit) = &mut item.text_edit {
                    match edit {
                        CompletionTextEdit::Edit(edit) => {
                            edit.range = editor_range(&text, edit.range)
                        }
                        CompletionTextEdit::InsertAndReplace(edit) => {
                            edit.insert = editor_range(&text, edit.insert);
                            edit.replace = editor_range(&text, edit.replace);
                        }
                    }
                }
                for edit in item.additional_text_edits.iter_mut().flatten() {
                    edit.range = editor_range(&text, edit.range);
                }
            }
            Ok(response)
        })
    }

    fn is_completion_trigger(&self, _: usize, text: &str, _: &mut App) -> bool {
        text.chars()
            .last()
            .is_some_and(|c| c == '_' || c.is_alphanumeric())
            || self.capabilities["completionProvider"]["triggerCharacters"]
                .as_array()
                .is_some_and(|chars| chars.iter().any(|value| value.as_str() == Some(text)))
    }
}

impl HoverProvider for Session {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<Hover>>> {
        let task = self.request::<Option<Hover>>(
            &text.to_string(),
            "textDocument/hover",
            json!({"position": wire_position(text, offset)}),
            cx,
        );
        let text = text.clone();
        cx.background_executor().spawn(async move {
            Ok(task.await?.map(|hover| Hover {
                contents: hover::tooltip_contents(hover.contents),
                range: hover.range.map(|range| editor_range(&text, range)),
            }))
        })
    }
}

impl DefinitionProvider for Session {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<LocationLink>>> {
        let response = self.request::<Option<GotoDefinitionResponse>>(
            &text.to_string(),
            "textDocument/definition",
            json!({"position": wire_position(text, offset)}),
            cx,
        );
        let (text, uri) = (text.clone(), self.uri.clone());
        cx.background_executor().spawn(async move {
            let link = |location: Location| LocationLink {
                origin_selection_range: None,
                target_uri: location.uri,
                target_range: location.range,
                target_selection_range: location.range,
            };
            let mut links = match response.await? {
                Some(GotoDefinitionResponse::Scalar(location)) => vec![link(location)],
                Some(GotoDefinitionResponse::Array(locations)) => {
                    locations.into_iter().map(link).collect()
                }
                Some(GotoDefinitionResponse::Link(links)) => links,
                None => Vec::new(),
            };
            for link in &mut links {
                if link.target_uri.as_str() == uri {
                    link.target_range = editor_range(&text, link.target_range);
                    link.target_selection_range = editor_range(&text, link.target_selection_range);
                }
                link.origin_selection_range = link
                    .origin_selection_range
                    .map(|range| editor_range(&text, range));
            }
            Ok(links)
        })
    }
}

impl DocumentColorProvider for Session {
    fn document_colors(
        &self,
        text: &Rope,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<ColorInformation>>> {
        let task = self.request::<Option<Vec<ColorInformation>>>(
            &text.to_string(),
            "textDocument/documentColor",
            json!({}),
            cx,
        );
        let text = text.clone();
        cx.background_executor().spawn(async move {
            let mut colors = task.await?.unwrap_or_default();
            for color in &mut colors {
                color.range = editor_range(&text, color.range);
            }
            Ok(colors)
        })
    }
}

impl InlayHintProvider for Session {
    fn inlay_hints(
        &self,
        text: &Rope,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<InlayHint>>> {
        let task = self.request::<Option<Vec<InlayHint>>>(
            &text.to_string(),
            "textDocument/inlayHint",
            json!({"range": lsp_range(text, range)}),
            cx,
        );
        let text = text.clone();
        cx.background_executor().spawn(async move {
            let mut hints = task.await?.unwrap_or_default();
            for hint in &mut hints {
                hint.position = text.offset_to_position(wire_offset(&text, hint.position));
            }
            Ok(hints)
        })
    }
}

impl DocumentRangeSemanticTokensProvider for Session {
    fn legend(&self) -> SemanticTokensLegend {
        serde_json::from_value(self.capabilities["semanticTokensProvider"]["legend"].clone())
            .unwrap_or_default()
    }

    fn semantic_tokens(
        &self,
        text: &Rope,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<SemanticTokens>> {
        let task = self.request::<Option<SemanticTokens>>(
            &text.to_string(),
            "textDocument/semanticTokens/range",
            json!({"range": lsp_range(text, range)}),
            cx,
        );
        let text = text.clone();
        cx.background_executor().spawn(async move {
            let mut tokens = task.await?.unwrap_or(SemanticTokens {
                result_id: None,
                data: Vec::new(),
            });
            let (mut line, mut wire_col, mut editor_col) = (0, 0, 0);
            for token in &mut tokens.data {
                line += token.delta_line;
                if token.delta_line > 0 {
                    wire_col = 0;
                    editor_col = 0;
                }
                wire_col += token.delta_start;
                let start =
                    text.offset_to_position(wire_offset(&text, Position::new(line, wire_col)));
                let end = text.offset_to_position(wire_offset(
                    &text,
                    Position::new(line, wire_col + token.length),
                ));
                token.delta_start = start.character.saturating_sub(editor_col);
                token.length = end.character.saturating_sub(start.character);
                editor_col = start.character;
            }
            Ok(tokens)
        })
    }
}

fn lsp_range(text: &Rope, range: Range<usize>) -> lsp_types::Range {
    lsp_types::Range::new(
        wire_position(text, range.start),
        wire_position(text, range.end),
    )
}

impl CodeActionProvider for Session {
    fn id(&self) -> SharedString {
        "sourcekit-lsp".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<CodeAction>>> {
        let text = state.read(cx).text();
        let source = text.to_string();
        let version = self.sync(&source);
        let range = lsp_range(text, range);
        let diagnostics: Vec<_> = self
            .diagnostics
            .borrow()
            .iter()
            .filter(|diagnostic| {
                (
                    diagnostic.range.start.line,
                    diagnostic.range.start.character,
                ) <= (range.end.line, range.end.character)
                    && (range.start.line, range.start.character)
                        <= (diagnostic.range.end.line, diagnostic.range.end.character)
            })
            .cloned()
            .collect();
        let task = self.request::<Option<CodeActionResponse>>(
            &source,
            "textDocument/codeAction",
            json!({"range": range, "context": {"diagnostics": diagnostics}}),
            cx,
        );
        let uri = self.uri.clone();
        cx.background_executor().spawn(async move {
            Ok(task
                .await?
                .unwrap_or_default()
                .into_iter()
                .filter_map(|item| match item {
                    CodeActionOrCommand::CodeAction(mut action)
                        if action.disabled.is_none()
                            && action.command.is_none()
                            && action
                                .edit
                                .as_ref()
                                .is_some_and(|edit| local_edits(edit, &uri).is_ok()) =>
                    {
                        action.data = Some(json!(version));
                        Some(action)
                    }
                    _ => None,
                })
                .collect())
        })
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        // The editor calls this while it is being updated, so it cannot be
        // read here. Edits keep the document in sync, so the version that
        // SourceKit-LSP last saw tells whether the action is stale.
        let version = self.document.borrow().0;
        if action.data.as_ref().and_then(Value::as_i64) != Some(i64::from(version)) {
            return Task::ready(Err(anyhow::anyhow!("Swift code action is stale")));
        }
        let edits = match action
            .edit
            .context("Missing code action edits")
            .and_then(|edit| local_edits(&edit, &self.uri))
        {
            Ok(edits) => edits,
            Err(error) => return Task::ready(Err(error)),
        };
        window.spawn(cx, async move |cx| {
            state.update_in(cx, |state, window, cx| apply_edits(state, edits, window, cx))?
        })
    }
}

pub fn local_edits(edit: &WorkspaceEdit, uri: &str) -> Result<Vec<TextEdit>> {
    if let Some(changes) = &edit.document_changes {
        let DocumentChanges::Edits(changes) = changes else {
            bail!("File operations are unsupported");
        };
        let mut output = Vec::new();
        for change in changes {
            if change.text_document.uri.as_str() != uri {
                bail!("Edit spans multiple files");
            }
            output.extend(change.edits.iter().map(|edit| match edit {
                OneOf::Left(edit) => edit.clone(),
                OneOf::Right(edit) => edit.text_edit.clone(),
            }));
        }
        return Ok(output);
    }
    let mut output = Vec::new();
    for (file, edits) in edit.changes.iter().flatten() {
        if file.as_str() != uri {
            bail!("Edit spans multiple files");
        }
        output.extend(edits.iter().cloned());
    }
    Ok(output)
}

pub fn apply_edits(
    state: &mut EditorState,
    edits: Vec<TextEdit>,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) -> Result<()> {
    if edits.is_empty() {
        return Ok(());
    }
    let rope = state.text();
    let mut source = rope.to_string();
    let mut replacements: Vec<_> = edits
        .into_iter()
        .map(|edit| {
            (
                wire_offset(rope, edit.range.start)..wire_offset(rope, edit.range.end),
                edit.new_text,
            )
        })
        .collect();
    replacements.sort_by_key(|(range, _)| (range.start, range.end));
    let mut end = source.len();
    for (range, replacement) in replacements.into_iter().rev() {
        if range.start > range.end
            || range.end > end
            || !source.is_char_boundary(range.start)
            || !source.is_char_boundary(range.end)
        {
            bail!("Invalid or overlapping Swift edits");
        }
        end = range.start;
        source.replace_range(range, &replacement);
    }
    state.replace_all(source, window, cx);
    Ok(())
}

pub fn wire_position(text: &Rope, offset: usize) -> Position {
    let location = text.offset_to_position(offset);
    let start = text.line_start_offset(location.line as usize);
    Position::new(
        location.line,
        text.slice(start..offset)
            .chars()
            .map(char::len_utf16)
            .sum::<usize>() as u32,
    )
}

pub fn wire_offset(text: &Rope, position: Position) -> usize {
    let line = position.line as usize;
    if line >= text.lines_len() {
        return text.len();
    }
    let mut offset = text.line_start_offset(line);
    let mut remaining = position.character as usize;
    for c in text.slice_line(line).chars() {
        if matches!(c, '\r' | '\n') || c.len_utf16() > remaining {
            break;
        }
        remaining -= c.len_utf16();
        offset += c.len_utf8();
    }
    offset
}

pub fn editor_range(text: &Rope, range: lsp_types::Range) -> lsp_types::Range {
    lsp_types::Range::new(
        text.offset_to_position(wire_offset(text, range.start)),
        text.offset_to_position(wire_offset(text, range.end)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn utf16_coordinates_after_non_bmp_character() {
        let text = Rope::from("let value = \"🧪\"\r\nText(value)");
        let offset = text.to_string().find("\"\r").unwrap();
        let position = wire_position(&text, offset);
        assert_eq!(position.character, 15);
        assert_eq!(wire_offset(&text, position), offset);
        assert_eq!(text.offset_to_position(offset).character, 14);
    }
}
