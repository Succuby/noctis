use crate::listing::SortBy;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum View {
    Details,
    Grid,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub show_hidden: bool,
    pub show_extensions: bool,
    pub preview: bool,
    pub view: View,
    pub tile: f32,
    pub sort: SortBy,
    pub descending: bool,
    pub pinned: Vec<PathBuf>,
    pub reopen_tabs: bool,
    /// Folders of the last session; `None` is Home.
    pub tabs: Vec<Option<PathBuf>>,
    pub confirm_recycle: bool,
    pub window: Option<[f32; 2]>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            show_hidden: false,
            show_extensions: true,
            preview: true,
            view: View::Details,
            tile: 112.0,
            sort: SortBy::Name,
            descending: false,
            pinned: vec![],
            reopen_tabs: true,
            tabs: vec![],
            confirm_recycle: false,
            window: None,
        }
    }
}

fn file() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Noctis").join("settings.json"))
}
pub fn load() -> Settings {
    file()
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
/// Written beside the old file and swapped in, so a crash can't leave half of it.
pub fn save(s: &Settings) -> std::io::Result<()> {
    let Some(f) = file() else { return Ok(()) };
    std::fs::create_dir_all(f.parent().unwrap())?;
    let tmp = f.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(s)?)?;
    std::fs::rename(tmp, f)
}
