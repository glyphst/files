//! Bevy-style `dylib` aggregator crate.
//! Enabling `--features dynamic_linking` on `glyphst-files` dynamically links
//! all heavy engine crates from a single precompiled `.so`/`.dylib`.

pub use glyphst_core;
pub use glyphst_edit;
pub use glyphst_plugin_consult;
pub use glyphst_plugin_diskusage;
pub use glyphst_plugin_editor;
pub use glyphst_plugin_files;
pub use glyphst_plugin_git;
pub use glyphst_plugin_orderless;
pub use glyphst_plugin_terminal;
pub use glyphst_plugin_vertico_multiform;
pub use glyphst_plugin_which_key;
pub use glyphst_plugin_zoxide;
pub use glyphst_sdk;
pub use glyphst_ui_tui;
