use crate::{DocumentEvent, Workspace};
use gpui_kit::{
    component::{
        WindowExt,
        button::{Button, ButtonVariants},
    },
    prelude::*,
    *,
};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

fn write_new(path: &Path, text: &str) -> io::Result<()> {
    fs::File::create_new(path)?.write_all(text.as_bytes())
}

fn write_document(path: &Path, saved: Option<&str>, text: &str) -> io::Result<()> {
    match fs::read_to_string(path) {
        Ok(current) if Some(current.as_str()) == saved => fs::write(path, text),
        Err(e) if e.kind() == io::ErrorKind::NotFound && saved.is_none() => write_new(path, text),
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Err(io::Error::other("File changed on disk. Save cancelled.")),
    }
}

impl Workspace {
    pub(crate) fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.read_only {
            return false;
        }
        let source = self.editor.read(cx).value().to_string();
        cx.notify();
        match write_document(&self.path, self.saved.as_deref(), &source) {
            Ok(()) => {
                if let Some(lsp) = &self.lsp {
                    lsp.save(&source);
                }
                self.saved = Some(source);
                self.save_error = None;
                cx.emit(DocumentEvent::Edited);
                true
            }
            Err(error) => {
                let message = error.to_string();
                self.save_error = Some(message.clone());
                let name = self.file_name();
                let doc = cx.weak_entity();
                let disk = fs::read_to_string(&self.path).ok();
                let diff: Option<SharedString> = disk
                    .filter(|text| Some(text) != self.saved.as_ref())
                    .map(|text| {
                        similar::TextDiff::from_lines(&text, &source)
                            .unified_diff()
                            .header("On disk", "Your edits")
                            .to_string()
                            .into()
                    });
                window.open_dialog(cx, move |dialog, _, _| {
                    let doc = doc.clone();
                    let diff = diff.clone();
                    dialog
                        .title(format!("Couldn’t save {name}"))
                        .w(px(600.))
                        .child(message.clone())
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .when_some(diff, |row, diff| {
                                    row.child(Button::new("compare").label("Compare").on_click(
                                        move |_, window, cx| {
                                            let diff = diff.clone();
                                            window.open_dialog(cx, move |dialog, _, _| {
                                                dialog.title("Compare changes").w(px(720.)).child(
                                                    div()
                                                        .id("disk-diff")
                                                        .max_h(px(320.))
                                                        .overflow_y_scroll()
                                                        .font_family("Menlo")
                                                        .text_sm()
                                                        .child(diff.clone()),
                                                )
                                            });
                                        },
                                    ))
                                })
                                .child(
                                    Button::new("copy")
                                        .primary()
                                        .label("Save a Copy…")
                                        .on_click(move |_, window, cx| {
                                            window.close_dialog(cx);
                                            let _ =
                                                doc.update(cx, |doc, cx| doc.save_copy(window, cx));
                                        }),
                                )
                                .child(
                                    Button::new("cancel-save")
                                        .label("Cancel")
                                        .on_click(|_, window, cx| window.close_dialog(cx)),
                                ),
                        )
                });
                false
            }
        }
    }

    fn save_copy(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parent) = self.path.parent() else {
            return;
        };
        let name = format!("Copy of {}", self.file_name());
        let source = self.editor.read(cx).value().to_string();
        let project = self.project.clone();
        let _ = project.update(cx, |project, cx| project.set_menu_open(true, cx));
        let selection = cx.prompt_for_new_path(parent, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let selection = selection.await;
            let _ = project.update(cx, |project, cx| project.set_menu_open(false, cx));
            let result = match selection {
                Ok(Ok(Some(path))) => write_new(&path, &source).map(|_| path),
                Ok(Err(e)) => Err(io::Error::other(e.to_string())),
                _ => return,
            };
            let _ = this.update_in(cx, |doc, window, cx| {
                let message = match &result {
                    Ok(path) => format!(
                        "Copy saved to {}. The original still has unsaved edits.",
                        path.display()
                    ),
                    Err(e) => format!("Couldn’t save the copy. Choose a new filename. {e}"),
                };
                if result.is_ok() {
                    doc.save_error = None;
                }
                cx.notify();
                window.open_dialog(cx, move |dialog, _, _| {
                    dialog.title("Save a Copy").child(message.clone())
                });
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{fs, write_document, write_new};

    #[test]
    fn preserves_external_edits_and_existing_copies() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("View.swift");
        write_document(&file, None, "old").unwrap();
        write_document(&file, Some("old"), "external").unwrap();
        assert!(write_document(&file, Some("old"), "local").is_err());
        assert!(write_new(&file, "local").is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "external");
        let copy = dir.path().join("copy.swift");
        write_new(&copy, "local").unwrap();
        assert_eq!(fs::read_to_string(copy).unwrap(), "local");
    }
}
