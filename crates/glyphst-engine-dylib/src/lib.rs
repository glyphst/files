//! Bevy-style `dylib` aggregator crate.
//! Enabling `--features dynamic_linking` on `glyphst-files` dynamically links
//! all heavy engine crates (`glyphst-core`, `glyphst-ui-tui`, `tree-sitter`, `ropey`, etc.)
//! from a single precompiled `.so`/`.dylib` so user config edits rebuild in ~1 second.

pub use glyphst_core;
pub use glyphst_edit;
pub use glyphst_plugin_editor;
pub use glyphst_plugin_miller;
pub use glyphst_sdk;
pub use glyphst_ui_tui;
