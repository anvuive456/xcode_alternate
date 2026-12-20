use lsp_types::{Documentation, HoverContents, MarkedString, MarkupContent, MarkupKind};
use markdown::{ParseOptions, mdast::Node};
use std::ops::Range;

/// GPUI Kit 1.0 measures failed images as a single line, even when their
/// alternate text contains a newline. Keep images out of editor tooltips
/// and preserve their descriptions as text.
pub(super) fn tooltip_contents(contents: HoverContents) -> HoverContents {
    let value = match contents {
        HoverContents::Markup(markup) => markup.value,
        HoverContents::Scalar(item) => marked_value(item),
        HoverContents::Array(items) => items
            .into_iter()
            .map(marked_value)
            .collect::<Vec<_>>()
            .join("\n\n"),
    };
    HoverContents::Markup(MarkupContent {
        kind: MarkupKind::Markdown,
        value: replace_images(value),
    })
}

/// Completion documentation is shown in the same kind of popup as hovers.
pub(super) fn completion_documentation(documentation: Documentation) -> Documentation {
    match documentation {
        Documentation::MarkupContent(markup) if markup.kind == MarkupKind::Markdown => {
            Documentation::MarkupContent(MarkupContent {
                kind: MarkupKind::Markdown,
                value: replace_images(markup.value),
            })
        }
        other => other,
    }
}

fn marked_value(item: MarkedString) -> String {
    match item {
        MarkedString::String(value) => value,
        MarkedString::LanguageString(code) => code.value,
    }
}

fn replace_images(mut markdown: String) -> String {
    if !markdown.contains("![") && !markdown.contains('<') {
        return markdown;
    }

    let mut options = ParseOptions::gfm();
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    let Ok(root) = ::markdown::to_mdast(&markdown, &options) else {
        return escape_markdown(&markdown);
    };
    let mut replacements = Vec::new();
    collect_images(&root, &mut replacements);
    for (range, description) in replacements.into_iter().rev() {
        markdown.replace_range(range, &description);
    }
    markdown
}

fn collect_images(node: &Node, replacements: &mut Vec<(Range<usize>, String)>) {
    let alt = match node {
        Node::Image(image) => Some(image.alt.as_str()),
        Node::ImageReference(image) => Some(image.alt.as_str()),
        Node::Html(html) if html.value.to_ascii_lowercase().contains("<img") => {
            // Keep the other content of an HTML block visible as literal text.
            if let Some(position) = node.position() {
                replacements.push((
                    position.start.offset..position.end.offset,
                    escape_markdown(&html.value),
                ));
            }
            None
        }
        _ => None,
    };
    if let (Some(alt), Some(position)) = (alt, node.position()) {
        let alt = alt.split_whitespace().collect::<Vec<_>>().join(" ");
        let label = if alt.is_empty() {
            "Image".into()
        } else {
            escape_markdown(&alt)
        };
        replacements.push((position.start.offset..position.end.offset, label));
    }
    if let Some(children) = node.children() {
        for child in children {
            collect_images(child, replacements);
        }
    }
}

fn escape_markdown(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_ascii_punctuation() {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_image_alt_preserves_swift_docs_and_code_examples() {
        let source = "📘 **SwiftUI**\n\n![A preview\nwith *text*](missing.png)\n\n```swift\nlet sample = \"![code](example)\"\n```";
        assert_eq!(
            replace_images(source.into()),
            "📘 **SwiftUI**\n\nA preview with text\n\n```swift\nlet sample = \"![code](example)\"\n```"
        );
    }

    #[test]
    fn completion_documentation_drops_multiline_image_alt() {
        let documentation = completion_documentation(Documentation::MarkupContent(MarkupContent {
            kind: MarkupKind::Markdown,
            value: "Shows a list.\n\n![A list with\nthree rows](list.png)".into(),
        }));
        let Documentation::MarkupContent(markup) = documentation else {
            panic!("markdown expected");
        };
        assert!(!markup.value.contains("!["), "{}", markup.value);
        assert!(markup.value.contains("A list with three rows"), "{}", markup.value);
        let plain = completion_documentation(Documentation::String("![x](y)".into()));
        assert_eq!(plain, Documentation::String("![x](y)".into()));
    }

    #[test]
    fn handles_reference_images_and_html() {
        let source = r#"![A view][diagram] and <IMG src="broken.png" alt="Some&#10;text">.

[diagram]: missing.png
"#;
        let result = replace_images(source.into());
        let body = result.lines().next().unwrap();
        assert!(body.starts_with("A view and \\<IMG"));
        assert!(result.contains("[diagram]: missing.png"));
    }
}
