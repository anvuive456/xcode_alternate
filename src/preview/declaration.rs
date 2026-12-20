use std::{cell::RefCell, ops::Range};
use tree_sitter::{Node, Parser};

thread_local! {
    static PARSER: RefCell<Parser> = RefCell::new({
        let mut parser = Parser::new();
        parser.set_language(&tree_sitter_swift::LANGUAGE.into())
            .expect("Swift grammar must match Tree-sitter");
        parser
    });
}

#[derive(Debug, Clone)]
pub struct Declaration {
    pub name: String,
    pub range: Range<usize>,
    pub body: Range<usize>,
    pub body_line: usize,
    pub properties: Vec<PreviewProperty>,
    /// Layout requested by `traits:`. Other traits are listed in `unsupported`.
    pub layout: Layout,
    pub unsupported: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Layout {
    /// `.defaultLayout`: the canvas decides the size.
    Default,
    /// `.sizeThatFitsLayout`: the view's ideal size.
    SizeThatFits,
    /// `.fixedLayout(width:height:)` in points.
    Fixed(f64, f64),
}

#[derive(Debug, Clone)]
pub struct PreviewProperty {
    pub range: Range<usize>,
    pub annotation: Range<usize>,
    pub line: usize,
}

pub fn find(source: &str) -> Vec<Declaration> {
    if !source.contains("#Preview") {
        return Vec::new();
    }
    PARSER.with_borrow_mut(|parser| {
        let Some(tree) = parser.parse(source, None) else {
            return Vec::new();
        };
        let mut declarations = Vec::new();
        let mut cursor = tree.root_node().walk();
        for node in tree.root_node().named_children(&mut cursor) {
            // #Preview is a freestanding declaration, never a nested expression.
            if node.kind() != "macro_invocation" {
                continue;
            }
            let mut children = node.walk();
            let Some(identifier) = node
                .named_children(&mut children)
                .find(|child| child.kind() == "simple_identifier")
            else {
                continue;
            };
            if &source[identifier.byte_range()] != "Preview" {
                continue;
            }
            let Some(body) = find_body(node) else {
                continue;
            };
            let literal = &source[body.byte_range()];
            if body.is_missing() || !literal.starts_with('{') || !literal.ends_with('}') {
                continue;
            }
            let line = node.start_position().row + 1;
            let arguments = parse_arguments(&source[identifier.end_byte()..body.start_byte()]);
            let name = arguments
                .name
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| format!("Preview at line {line}"));
            declarations.push(Declaration {
                name,
                layout: arguments.layout,
                unsupported: arguments.unsupported,
                range: node.byte_range(),
                body: body.byte_range(),
                body_line: body.start_position().row + 1,
                properties: preview_properties(body, source),
            });
        }
        declarations
    })
}

struct Arguments {
    name: Option<String>,
    layout: Layout,
    unsupported: Vec<String>,
}

/// Reads the macro argument list, e.g. `("Name", traits: .fixedLayout(width: 200, height: 100))`.
/// Traits are variadic, so unlabeled arguments after `traits:` are traits too.
fn parse_arguments(text: &str) -> Arguments {
    let mut result = Arguments {
        name: None,
        layout: Layout::Default,
        unsupported: Vec::new(),
    };
    let text = text.trim();
    let Some(inner) = text
        .strip_prefix('(')
        .and_then(|text| text.strip_suffix(')'))
    else {
        return result;
    };
    let mut in_traits = false;
    for (index, argument) in split_top_level(inner).into_iter().enumerate() {
        let argument = argument.trim();
        if index == 0 && argument.starts_with('"') {
            result.name = argument[1..]
                .split_once('"')
                .map(|(name, _)| name.to_owned());
            continue;
        }
        let label = argument
            .split_once(':')
            .map(|(label, rest)| (label.trim(), rest.trim()))
            .filter(|(label, _)| label.chars().all(|c| c.is_alphanumeric() || c == '_'));
        let trait_text = match label {
            Some(("traits", rest)) => {
                in_traits = true;
                rest
            }
            Some((other, _)) => {
                in_traits = false;
                result.unsupported.push(format!("{other}:"));
                continue;
            }
            None if in_traits => argument,
            None => continue,
        };
        match parse_trait(trait_text) {
            Some(layout) => result.layout = layout,
            None => result.unsupported.push(trait_text.to_owned()),
        }
    }
    result
}

fn parse_trait(text: &str) -> Option<Layout> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    match compact.as_str() {
        ".defaultLayout" => return Some(Layout::Default),
        ".sizeThatFitsLayout" => return Some(Layout::SizeThatFits),
        _ => {}
    }
    let inner = compact.strip_prefix(".fixedLayout(")?.strip_suffix(')')?;
    let mut width = None;
    let mut height = None;
    for part in inner.split(',') {
        let (label, value) = part.split_once(':')?;
        let value = value
            .parse::<f64>()
            .ok()
            .filter(|v| *v > 0. && v.is_finite())?;
        match label {
            "width" => width = Some(value),
            "height" => height = Some(value),
            _ => return None,
        }
    }
    Some(Layout::Fixed(width?, height?))
}

/// Splits on commas outside parentheses, brackets and string literals.
fn split_top_level(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    let mut start = 0;
    for (index, c) in text.char_indices() {
        if in_string {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    if !text[start..].trim().is_empty() {
        parts.push(&text[start..]);
    }
    parts
}

fn preview_properties(body: Node<'_>, source: &str) -> Vec<PreviewProperty> {
    let mut children = body.walk();
    let Some(statements) = body
        .named_children(&mut children)
        .find(|node| node.kind() == "statements")
    else {
        return Vec::new();
    };
    let mut cursor = statements.walk();
    statements
        .named_children(&mut cursor)
        .filter_map(|property| {
            if property.kind() != "property_declaration" {
                return None;
            }
            let mut cursor = property.walk();
            let modifiers = property
                .named_children(&mut cursor)
                .find(|node| node.kind() == "modifiers")?;
            let mut cursor = modifiers.walk();
            let annotation = modifiers.named_children(&mut cursor).find(|node| {
                node.kind() == "attribute" && &source[node.byte_range()] == "@Previewable"
            })?;
            Some(PreviewProperty {
                range: property.byte_range(),
                annotation: annotation.byte_range(),
                line: property.start_position().row + 1,
            })
        })
        .collect()
}

fn find_body(node: Node<'_>) -> Option<Node<'_>> {
    if node.kind() == "lambda_literal" {
        return Some(node);
    }
    let mut children = node.walk();
    node.named_children(&mut children)
        .filter_map(find_body)
        .last()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_real_macros_and_ignores_comments_and_strings() {
        let text = r##"
import SwiftUI
// #Preview { EmptyView() }
let example = "#Preview { EmptyView() }"
/* #Preview { EmptyView() } */
#Preview("Counter", traits: .sizeThatFitsLayout) {
    VStack {
        Button("Tap") {}
    }
}
#Preview { Text("Second") }
"##;
        let declarations = find(text);
        assert_eq!(declarations.len(), 2);
        assert_eq!(declarations[0].name, "Counter");
        assert!(text[declarations[0].body.clone()].contains("Button"));
        assert_eq!(&text[declarations[1].body.clone()], "{ Text(\"Second\") }");
        assert!(find("let hint = \"#Preview {}\"").is_empty());
        assert_eq!(declarations[0].layout, Layout::SizeThatFits);
        assert_eq!(declarations[1].layout, Layout::Default);
        assert!(declarations[1].name.starts_with("Preview at line"));
    }

    #[test]
    fn parses_layout_traits_and_reports_unsupported_ones() {
        let text = r#"import SwiftUI
#Preview("Card, wide", traits: .fixedLayout(width: 320, height: 180.5), .landscapeLeft) { Text("A") }
#Preview(traits: .sizeThatFitsLayout) { Text("B") }
#Preview("Window", windowStyle: .plain) { Text("C") }
"#;
        let declarations = find(text);
        assert_eq!(declarations.len(), 3);
        assert_eq!(declarations[0].name, "Card, wide");
        assert_eq!(declarations[0].layout, Layout::Fixed(320., 180.5));
        assert_eq!(declarations[0].unsupported, [".landscapeLeft"]);
        assert_eq!(declarations[1].layout, Layout::SizeThatFits);
        assert!(declarations[1].unsupported.is_empty());
        assert_eq!(declarations[2].unsupported, ["windowStyle:"]);
    }
}
