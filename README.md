# `glyphst-files`

A keyboard-first, Pure XMonad-Rust extensible super-application in the **`glyphst`** family—unifying Yazi-style spatial navigation, Plan 9 "everything is a file" Virtual Filesystems (`file://`, `state://`, future `git://`/`mail://`), plugin-owned custom UIs, and a shared multi-paradigm editing engine (`Modern` CUA / `micro`, `Helix`, `Emacs`; ready for `Emacs-Meow` and `Vim`).

## Architecture

- **`glyphst-sdk`** — Thin, zero-heavy-dependency plugin SDK (URIs, Semantic VFS traits, 3-layer Semantic `ThemeToken`s, `KeyContext` + `Action`s, frontend-agnostic GPUI-inspired `UiNode` IR, Bevy-inspired `AppPlugin` / `PluginView`).
- **`glyphst-edit`** — Shared `ropey`-backed text engine (`SingleLine` & `MultiLine`, multi-cursor `SelectionSet`, `UndoTree`, `KillRing`) with swappable `EditScheme`s (`modern`, `helix`, `emacs`) embedded across every prompt and code buffer.
- **`glyphst-core`** — Headless workspace kernel (binary split panes, focus-tree keymap bubbling, protected shell escape hatches, conflict detector, `file://` + Plan 9 `state://` VFS, Command Palette, Key Inspector, Which-Key & Transient overlays).
- **`glyphst-ui-tui`** — Ratatui + Crossterm TUI frontend with Kitty Keyboard Enhancement Protocol support (leaving the core decoupled for a future GPUI GUI frontend).
- **`glyphst-plugin-miller`** — Yazi-style 3-column spatial browser over any VFS scheme with async previews and shared `glyphst-edit` inline rename/create/filter prompts.
- **`glyphst-plugin-editor`** — Full-pane Code & Markdown editor with `tree-sitter` syntax highlighting (Rust, JSON, Markdown) and formatted Markdown Reader mode.
- **`glyphst-engine-dylib`** — Optional Bevy-style shared library (`--features dynamic_linking`) paired with `mold` linker for ~1s incremental XMonad-style Rust rebuilds.

## Running & Fast Builds

```bash
# Run the TUI in the current directory (or pass any directory/URI such as `state:///`)
cargo run -p glyphst-files

# Fast incremental XMonad-style dev builds (Bevy dynamic_linking + mold)
cargo build -p glyphst-files --features dynamic_linking

# Run full workspace test suite
cargo test --workspace
```

## Keybindings Quick Reference

| Scope | Key | Action |
| :--- | :--- | :--- |
| **Protected Shell (Always Active)** | `Alt-h/j/k/l` | Focus adjacent split pane |
| | `Alt-x` | Open Command Palette (supports `open <uri>`, e.g. `open state:///`) |
| | `Ctrl-q` | Quit |
| **Normal Navigation (Universal)** | `h/j/k/l`, `gg`, `G` | Spatial / list navigation |
| | `Enter` | Open directory or open file in side-by-side Editor pane |
| | `v` / `y` / `p` / `d` / `r` / `a` / `/` / `.` | Mark, yank, paste, delete, rename, create, filter, toggle hidden |
| | `?` / `:` | Context-aware Key Inspector / Command Palette |
| **Leader (`Space`)** | `Space w v` / `Space w s` / `Space w q` | Split pane horizontally/vertically, close pane |
| | `Space e m` / `Space e h` / `Space e e` | Live-switch shared edit scheme (`modern` / `helix` / `emacs`) |
| | `Space t` / `Space s` | Cycle theme / Inspect Plan 9 `state:///` VFS |
| **Editor Pane** | `Ctrl-s` / `Alt-p` | Save buffer / Toggle Markdown Reader mode (`.md` files) |
