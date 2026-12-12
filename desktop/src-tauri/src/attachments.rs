use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{Emitter, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use twinny_core::workspace_file::read_workspace_file;

const MAX_FILES: usize = 8;
const MAX_BYTES: usize = 32 * 1024;
const FILE_SECTION: &str = "\n\nAttached UTF-8 files (JSON):\n";

#[derive(Clone, Serialize)]
pub struct Attachment {
    id: u32,
    name: String,
    path: String,
}

#[derive(Deserialize, Serialize)]
pub struct AttachedText {
    pub name: String,
    pub text: String,
}

#[derive(Default)]
pub struct DraftAttachments(Mutex<Draft>);

#[derive(Default)]
struct Draft {
    next: u32,
    files: BTreeMap<u32, (Attachment, String)>,
    drop: Option<(u32, Vec<PathBuf>)>,
}

impl Draft {
    fn next_id(&mut self) -> Result<u32, &'static str> {
        self.next = self.next.checked_add(1).ok_or("attachmentUnavailable")?;
        Ok(self.next)
    }
}

impl DraftAttachments {
    pub fn attach(&self, paths: Vec<PathBuf>) -> Result<Vec<Attachment>, &'static str> {
        if paths.len() > MAX_FILES {
            return Err("attachmentLimit");
        }
        let mut unique = HashSet::new();
        let mut files = paths
            .into_iter()
            .filter(|path| unique.insert(path.clone()))
            .map(|path| read_attachment(&path))
            .collect::<Result<Vec<_>, _>>()?;
        let mut display_paths = HashSet::new();
        files.retain(|(path, _, _)| display_paths.insert(path.clone()));
        let mut draft = self.0.lock().map_err(|_| "attachmentUnavailable")?;
        let new_count = files
            .iter()
            .filter(|(path, _, _)| !draft.files.values().any(|(file, _)| &file.path == path))
            .count();
        if draft.files.len() + new_count > MAX_FILES {
            return Err("attachmentLimit");
        }
        let mut selected = Vec::with_capacity(files.len());
        for (path, name, text) in files {
            if let Some((file, _)) = draft.files.values().find(|(file, _)| file.path == path) {
                selected.push(file.clone());
                continue;
            }
            let id = draft.next_id()?;
            let file = Attachment { id, name, path };
            draft.files.insert(id, (file.clone(), text));
            selected.push(file);
        }
        Ok(selected)
    }

    pub fn discard(&self, ids: &[u32]) -> Result<(), &'static str> {
        let mut draft = self.0.lock().map_err(|_| "attachmentUnavailable")?;
        for id in ids {
            draft.files.remove(id);
        }
        Ok(())
    }

    pub fn prepare(&self, text: &str, ids: &[u32]) -> Result<String, &'static str> {
        if ids.is_empty() {
            return Ok(text.to_owned());
        }
        if ids.len() > MAX_FILES || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
            return Err("attachmentLimit");
        }
        let draft = self.0.lock().map_err(|_| "attachmentUnavailable")?;
        let files = ids
            .iter()
            .map(|id| {
                let (file, text) = draft.files.get(id).ok_or("attachmentUnavailable")?;
                Ok(AttachedText {
                    name: file.name.clone(),
                    text: text.clone(),
                })
            })
            .collect::<Result<Vec<_>, &'static str>>()?;
        let files = serde_json::to_string(&files).map_err(|_| "attachmentUnavailable")?;
        Ok(format!("{text}{FILE_SECTION}{files}"))
    }
}

pub fn split_attached_text(text: &str) -> (&str, Vec<AttachedText>) {
    if let Some((prompt, files)) = text.rsplit_once(FILE_SECTION)
        && files.starts_with('[')
        && files.ends_with(']')
        && let Ok(files) = serde_json::from_str::<Vec<AttachedText>>(files)
        && !files.is_empty()
        && files.len() <= MAX_FILES
    {
        return (prompt, files);
    }
    (text, Vec::new())
}

pub fn prompt_preview(preview: &str) -> &str {
    preview.rsplit_once(FILE_SECTION.trim())
        .filter(|(_, tail)| tail.trim_start().starts_with("[{\"name\":"))
        .map_or(preview, |(prompt, _)| prompt.trim_end())
}

fn read_attachment(path: &Path) -> Result<(String, String, String), &'static str> {
    let full_path = path
        .to_str()
        .filter(|_| path.is_absolute())
        .ok_or("attachmentUnavailable")?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("attachmentUnavailable")?;
    let parent = path.parent().ok_or("attachmentUnavailable")?;
    let bytes = read_workspace_file(parent, Path::new(name), MAX_BYTES).map_err(|error| {
        if error.kind() == std::io::ErrorKind::InvalidData {
            "attachmentTooLarge"
        } else {
            "attachmentUnavailable"
        }
    })?;
    let text = String::from_utf8(bytes).map_err(|_| "attachmentUnsupported")?;
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        return Err("attachmentUnsupported");
    }
    let (path, name) = visible_path(path, parent, full_path, name);
    Ok((path, name, text))
}

fn visible_path(path: &Path, parent: &Path, full_path: &str, name: &str) -> (String, String) {
    #[cfg(windows)]
    {
        // The Windows picker can return an 8.3 alias for a long path. Expand
        // the display name after the authorized read and keep the same parent.
        if full_path.contains('~')
            && let (Ok(expanded), Ok(parent)) = (path.canonicalize(), parent.canonicalize())
            && expanded.parent() == Some(parent.as_path())
            && let (Some(full_path), Some(name)) = (
                expanded.to_str(),
                expanded.file_name().and_then(|name| name.to_str()),
            )
        {
            let path = if let Some(unc) = full_path.strip_prefix(r"\\?\UNC\") {
                format!(r"\\{unc}")
            } else {
                full_path
                    .strip_prefix(r"\\?\")
                    .unwrap_or(full_path)
                    .to_owned()
            };
            return (path, name.to_owned());
        }
    }
    #[cfg(not(windows))]
    let _ = (path, parent);
    (full_path.to_owned(), name.to_owned())
}

#[tauri::command]
pub async fn pick_attachments(
    window: WebviewWindow,
    title: String,
) -> Result<Vec<Attachment>, &'static str> {
    check_window(&window)?;
    tokio::task::spawn_blocking(move || {
        let Some(selected) = window
            .dialog()
            .file()
            .set_parent(&window)
            .set_title(title)
            .blocking_pick_files()
        else {
            return Ok(Vec::new());
        };
        let paths = selected
            .into_iter()
            .map(|path| path.into_path().map_err(|_| "attachmentUnavailable"))
            .collect::<Result<Vec<_>, _>>()?;
        window.state::<DraftAttachments>().attach(paths)
    })
    .await
    .map_err(|_| "attachmentUnavailable")?
}

#[tauri::command]
pub async fn attach_drop(window: WebviewWindow, id: u32) -> Result<Vec<Attachment>, &'static str> {
    check_window(&window)?;
    tokio::task::spawn_blocking(move || {
        let state = window.state::<DraftAttachments>();
        let paths = {
            let mut draft = state.0.lock().map_err(|_| "attachmentUnavailable")?;
            match draft.drop.as_ref() {
                Some((pending, _)) if *pending == id => draft.drop.take().map(|(_, paths)| paths),
                _ => None,
            }
        };
        paths.map_or_else(|| Ok(Vec::new()), |paths| state.attach(paths))
    })
    .await
    .map_err(|_| "attachmentUnavailable")?
}

#[tauri::command]
pub fn remove_attachments(
    window: WebviewWindow,
    ids: Vec<u32>,
    state: State<'_, DraftAttachments>,
) -> Result<(), &'static str> {
    check_window(&window)?;
    state.discard(&ids)
}

pub(super) fn check_window(window: &WebviewWindow) -> Result<(), &'static str> {
    if window.label() != "main" {
        return Err("invalid_window");
    }
    Ok(())
}

pub fn window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, position }) = event else {
        return;
    };
    if window.label() != "main" {
        return;
    }
    let Ok(scale) = window.scale_factor() else {
        return;
    };
    let state = window.state::<DraftAttachments>();
    let Ok(mut draft) = state.0.lock() else {
        return;
    };
    let Ok(id) = draft.next_id() else {
        return;
    };
    // Retain only enough paths to distinguish a valid batch from a limit error.
    draft.drop = Some((id, paths.iter().take(MAX_FILES + 1).cloned().collect()));
    drop(draft);
    let point = position.to_logical::<f64>(scale);
    let _ = window.emit_to(
        "main",
        "twinny:attachment-drop",
        serde_json::json!({ "id": id, "x": point.x, "y": point.y }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_snapshots_long_unicode_paths_and_removal() {
        let root = std::env::temp_dir().join(format!("twinny-附件-{}", std::process::id()));
        let directory = root
            .join("较长的文件目录".repeat(10))
            .join("第二层目录".repeat(10))
            .join("with spaces and 中文".repeat(5));
        std::fs::create_dir_all(&directory).unwrap();
        let file = directory.join("需求 草稿.md");
        std::fs::write(&file, "原文\n第二行").unwrap();

        let state = DraftAttachments::default();
        let selected = state.attach(vec![file.clone(), file.clone()]).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].name, "需求 草稿.md");
        assert!(selected[0].path.len() > 260);
        std::fs::write(&file, "后来改动").unwrap();
        let id = selected[0].id;
        let actual = state.prepare(r"C:\用户\手写路径", &[id]).unwrap();
        let (prompt, files) = split_attached_text(&actual);
        assert_eq!(prompt, r"C:\用户\手写路径");
        assert_eq!(files[0].text, "原文\n第二行");
        assert!(!actual.contains(directory.to_str().unwrap()));
        state.discard(&[id]).unwrap();
        assert_eq!(
            state.prepare("保留草稿", &[id]),
            Err("attachmentUnavailable")
        );
        assert_eq!(state.prepare("保留草稿", &[]).unwrap(), "保留草稿");

        std::fs::write(&file, [0, 0xff]).unwrap();
        assert!(matches!(
            state.attach(vec![file.clone()]),
            Err("attachmentUnsupported")
        ));
        std::fs::write(&file, vec![b'x'; MAX_BYTES + 1]).unwrap();
        assert!(matches!(
            state.attach(vec![file.clone()]),
            Err("attachmentTooLarge")
        ));
        assert!(matches!(
            state.attach(vec![directory]),
            Err("attachmentUnavailable")
        ));
        std::fs::remove_dir_all(root).unwrap();
    }
}
