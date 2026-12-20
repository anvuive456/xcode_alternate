//! "Wrap with …" code actions for SwiftUI views, like Xcode's Embed in.
//!
//! The target is the selected lines, or else the view statement around the
//! cursor: the whole expression in a view builder, including its modifiers.

use anyhow::{Result, anyhow};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use lsp_types::{CodeAction, CodeActionKind};
use serde_json::json;
use std::{cell::RefCell, ops::Range};
use tree_sitter::{Node, Parser};

/// A container that can wrap a view.
pub struct Wrapper {
    pub title: &'static str,
    /// Text before the wrapped content, up to and including the opening brace.
    pub open: &'static str,
    /// Text after the content, after its closing line's indentation.
    pub close: &'static str,
}

pub const WRAPPERS: &[Wrapper] = &[
    Wrapper { title: "VStack", open: "VStack {", close: "}" },
    Wrapper { title: "HStack", open: "HStack {", close: "}" },
    Wrapper { title: "ZStack", open: "ZStack {", close: "}" },
    Wrapper { title: "Group", open: "Group {", close: "}" },
    Wrapper { title: "List", open: "List {", close: "}" },
    Wrapper { title: "ScrollView", open: "ScrollView {", close: "}" },
    Wrapper { title: "NavigationStack", open: "NavigationStack {", close: "}" },
    Wrapper { title: "Form", open: "Form {", close: "}" },
    Wrapper { title: "Section", open: "Section(\"<#Title#>\") {", close: "}" },
    Wrapper { title: "Button", open: "Button {\n<#INDENT#>    <#action#>\n<#INDENT#>} label: {", close: "}" },
    Wrapper { title: "if Condition", open: "if <#condition#> {", close: "}" },
    Wrapper { title: "ForEach", open: "ForEach(<#items#>, id: \\.self) { <#item#> in", close: "}" },
];

thread_local! {
    static PARSER: RefCell<Parser> = RefCell::new({
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_swift::LANGUAGE.into())
            .expect("Swift grammar must match Tree-sitter");
        parser
    });
}

/// Kinds that are views or control flow inside a view builder.
fn wrappable(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "call_expression"
            | "navigation_expression"
            | "simple_identifier"
            | "postfix_expression"
            | "if_statement"
            | "switch_statement"
            | "for_statement"
            | "ternary_expression"
    )
}

/// The byte range to wrap: whole selected lines, or the view statement at
/// `cursor`. Starts after the line's indentation.
pub fn target(source: &str, selection: Range<usize>) -> Option<Range<usize>> {
    if selection.start < selection.end {
        let start = source[..selection.start].rfind('\n').map_or(0, |at| at + 1);
        let mut end = selection.end;
        // A selection ending at the start of a line does not include that line.
        if end > start && source[..end].ends_with('\n') {
            end -= 1;
        }
        let end = end + source[end..].find('\n').unwrap_or(source.len() - end);
        let first = start + (source[start..end].len() - source[start..end].trim_start().len());
        let last = first + source[first..end].trim_end().len();
        return (first < last).then_some(first..last);
    }
    PARSER.with_borrow_mut(|parser| {
        let tree = parser.parse(source, None)?;
        let cursor = selection.start.min(source.len());
        // A zero-width lookup at the start of a token can return its parent
        // `statements`; descend to the statement that contains the cursor.
        let mut node = tree
            .root_node()
            .descendant_for_byte_range(cursor, cursor)?;
        while node.kind() == "statements" {
            let mut walk = node.walk();
            let Some(child) = node
                .named_children(&mut walk)
                .find(|child| child.start_byte() <= cursor && cursor <= child.end_byte())
            else {
                break;
            };
            node = child;
            if node.kind() != "statements" {
                // Already a statement of the body: wrap it.
                return wrappable(node).then(|| node.byte_range());
            }
        }
        let mut found = None;
        loop {
            let parent = node.parent()?;
            // A statement of a closure or computed property body.
            if parent.kind() == "statements" {
                if wrappable(node) {
                    found = Some(node.byte_range());
                }
                break;
            }
            node = parent;
        }
        found
    })
}

/// The source with `range` wrapped in `wrapper`, and the range of the first
/// `<#placeholder#>` in the result, if any.
pub fn wrap(source: &str, range: Range<usize>, wrapper: &Wrapper) -> (String, Option<Range<usize>>) {
    let line_start = source[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let indent = &source[line_start..range.start];
    let indent = if indent.chars().all(char::is_whitespace) { indent } else { "" };
    let content = &source[range.clone()];
    let mut body = String::new();
    for (index, line) in content.split('\n').enumerate() {
        if index > 0 {
            body.push('\n');
        }
        if index == 0 {
            body.push_str(indent);
            body.push_str("    ");
            body.push_str(line);
        } else if line.trim().is_empty() {
            body.push_str(line.trim_end());
        } else {
            body.push_str("    ");
            body.push_str(line);
        }
    }
    let open = wrapper.open.replace("<#INDENT#>", indent);
    let replacement = format!("{open}\n{body}\n{indent}{}", wrapper.close);
    let mut result = source.to_owned();
    result.replace_range(range.clone(), &replacement);
    let placeholder = replacement.find("<#").and_then(|start| {
        let end = replacement[start..].find("#>")? + start + 2;
        Some(range.start + start..range.start + end)
    });
    (result, placeholder)
}

pub struct WrapProvider;

impl CodeActionProvider for WrapProvider {
    fn id(&self) -> SharedString {
        "swiftui-wrap".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<CodeAction>>> {
        let source = state.read(cx).text().to_string();
        // The menu is a virtual list sized by its first row, in a monospaced
        // font: pad the first title so no other wrap title is cut off.
        let longest = WRAPPERS
            .iter()
            .map(|wrapper| wrapper.title.chars().count())
            .max()
            .unwrap_or(0);
        let actions = match target(&source, range) {
            Some(target) => WRAPPERS
                .iter()
                .enumerate()
                .map(|(index, wrapper)| CodeAction {
                    title: if index == 0 {
                        let padding = longest - wrapper.title.chars().count();
                        format!("Wrap with {}{}", wrapper.title, "\u{a0}".repeat(padding))
                    } else {
                        format!("Wrap with {}", wrapper.title)
                    },
                    kind: Some(CodeActionKind::REFACTOR_REWRITE),
                    data: Some(json!({
                        "wrapper": index,
                        "start": target.start,
                        "end": target.end,
                        "length": source.len(),
                    })),
                    ..Default::default()
                })
                .collect(),
            None => Vec::new(),
        };
        Task::ready(Ok(actions))
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let parsed = (|| {
            let data = action.data.ok_or_else(|| anyhow!("Missing wrap data"))?;
            let number = |key: &str| data[key].as_u64().map(|value| value as usize);
            let (Some(index), Some(start), Some(end), Some(length)) =
                (number("wrapper"), number("start"), number("end"), number("length"))
            else {
                return Err(anyhow!("Invalid wrap data"));
            };
            let wrapper = WRAPPERS.get(index).ok_or_else(|| anyhow!("Unknown wrapper"))?;
            Ok((wrapper, start..end, length))
        })();
        let (wrapper, range, length) = match parsed {
            Ok(parsed) => parsed,
            Err(error) => return Task::ready(Err(error)),
        };
        // The editor calls this while it is being updated; edit it afterwards.
        window.spawn(cx, async move |cx| {
            state.update_in(cx, |editor, window, cx| {
                let source = editor.text().to_string();
                if source.len() != length
                    || range.end > source.len()
                    || !source.is_char_boundary(range.start)
                    || !source.is_char_boundary(range.end)
                {
                    return Err(anyhow!("The file changed; try Wrap with again"));
                }
                let (wrapped, placeholder) = wrap(&source, range, wrapper);
                editor.replace_all(wrapped, window, cx);
                // Select the first placeholder so typing replaces it.
                if let Some(placeholder) = placeholder {
                    editor.set_selected_range(placeholder, cx);
                }
                Ok(())
            })?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{WRAPPERS, target, wrap};

    const SOURCE: &str = "struct V: View {\n    var body: some View {\n        VStack {\n            Text(\"Hi\")\n                .font(.title)\n            Image(systemName: \"star\")\n        }\n    }\n}\n";

    #[test]
    fn finds_view_statement_with_its_modifiers() {
        let cursor = SOURCE.find("Hi").unwrap();
        let range = target(SOURCE, cursor..cursor).unwrap();
        assert_eq!(&SOURCE[range], "Text(\"Hi\")\n                .font(.title)");
        let inside_modifier = SOURCE.find("title").unwrap();
        let range = target(SOURCE, inside_modifier..inside_modifier).unwrap();
        assert!(SOURCE[range].starts_with("Text("));
    }

    #[test]
    fn wraps_in_hstack_with_indentation() {
        let cursor = SOURCE.find("Image").unwrap();
        let range = target(SOURCE, cursor..cursor).unwrap();
        let (result, placeholder) = wrap(SOURCE, range, &WRAPPERS[1]);
        assert!(result.contains(
            "            HStack {\n                Image(systemName: \"star\")\n            }\n"
        ), "{result}");
        assert!(placeholder.is_none());
    }

    #[test]
    fn wraps_selected_lines_and_selects_placeholder() {
        let start = SOURCE.find("Text").unwrap();
        let end = SOURCE.find("Image").unwrap() + 5;
        let range = target(SOURCE, start..end).unwrap();
        let (result, placeholder) = wrap(SOURCE, range, &WRAPPERS[9]);
        assert!(result.contains("            Button {\n                <#action#>\n            } label: {\n                Text(\"Hi\")\n                    .font(.title)\n                Image(systemName: \"star\")\n            }\n"), "{result}");
        assert_eq!(&result[placeholder.unwrap()], "<#action#>");
    }

    #[test]
    fn ignores_declarations() {
        let cursor = SOURCE.find("struct").unwrap();
        assert_eq!(target(SOURCE, cursor..cursor), None);
    }
}
