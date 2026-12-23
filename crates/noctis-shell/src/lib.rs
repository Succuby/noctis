//! Shared by the app and the installer: brand constants, the theme, and
//! everything that touches how Windows opens folders.

pub mod integration;
pub mod theme;

pub const APP_NAME: &str = "Noctis";
pub const APP_EXE: &str = "noctis.exe";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
