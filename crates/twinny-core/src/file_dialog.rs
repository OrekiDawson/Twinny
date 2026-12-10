use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub enum PickMode<'a> {
    OpenFile,
    OpenFiles,
    Directory,
    Save { suggested_name: Option<&'a str> },
}

pub struct FileFilter<'a> {
    pub label: &'a str,
    pub extensions: &'a [&'a str],
}

pub struct FileDialog<'a> {
    pub title: &'a str,
    pub mode: PickMode<'a>,
    pub directory: Option<&'a Path>,
    pub filters: &'a [FileFilter<'a>],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileDialogError {
    Unavailable,
    InvalidSelection,
}

impl<'a> FileDialog<'a> {
    pub fn new(title: &'a str, mode: PickMode<'a>) -> Self {
        Self {
            title,
            mode,
            directory: None,
            filters: &[],
        }
    }

    /// Keep the rendered chooser's paths intact, including mount or portal
    /// paths. The eventual consumer validates access and opens the file.
    pub fn validate_selection(
        &self,
        selected: Option<Vec<PathBuf>>,
    ) -> Result<Option<Vec<PathBuf>>, FileDialogError> {
        let Some(selected) = selected else {
            return Ok(None);
        };
        if selected.is_empty()
            || (!matches!(self.mode, PickMode::OpenFiles) && selected.len() != 1)
            || selected.iter().any(|path| !path.is_absolute())
        {
            return Err(FileDialogError::InvalidSelection);
        }
        Ok(Some(selected))
    }
}
