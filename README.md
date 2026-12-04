# `glyphst-files`

A keyboard-first, Pure XMonad-Rust extensible super-application in the **`glyphst`** family—unifying Yazi-style spatial navigation, Emacs-inspired Buffer + Window management, Plan 9 "everything is a file" Virtual Filesystems (`file://`, `state://`, future `git://`/`mail://`), plugin-owned custom UIs, and a shared multi-paradigm editing engine (`Modern` CUA / `micro`, `Helix`, `Emacs`; ready for `Emacs-Meow` and `Vim`).

## Architecture

- **`glyphst-sdk`** — Thin, zero-heavy-dependency plugin SDK (URIs, Semantic VFS traits, Nerd Font icons, `TerminalCaps`, 3-layer Semantic `ThemeToken`s, GUI-ready `RowElement`s including `Image`/`ProgressBar`, `WindowId`/`BufferId`, `ContextMenuSpec`, `JobRecord`, `GlobalPluginHook`/`DockOverlay`, and `AppPlugin`/`PluginView`).
- **`glyphst-edit`** — Shared `ropey`-backed text engine (`SingleLine` & `MultiLine`, multi-cursor `SelectionSet`, `UndoTree`, `KillRing`) with swappable `EditScheme`s (`modern`, `helix`, `emacs`) embedded across every prompt and code buffer.
- **`glyphst-core`** — Headless workspace kernel (Emacs-style `BufferStore` + tiling `Window` stack with `Alt-[`/`Alt-]` history, zoom, winner-undo; `JobManager` with cancellation; dynamic Context Menu contributors; focus-tree keymap bubbling & conflict detector; `file://` + Plan 9 `state:///` introspection).
- **`glyphst-plugin-which-key`** — Decoupled Emacs-style full-width bottom Which-Key plugin with customizable delay and toggle.
- **`glyphst-ui-tui`** — Modern-terminal-first Ratatui + Crossterm TUI frontend (Kitty Keyboard Enhancement Protocol, DEC Mode 2026 synchronized zero-flicker output for Kitty/Ghostty/WezTerm/Rio/Foot, Nerd Icons, toggleable global status bar & per-window mode borders).
- **`glyphst-plugin-miller`** — Yazi-style 3-column spatial browser with Emacs-grade conditional `.when(...)` rules, GUI-ready `RowElement` formatters, custom sorters, customizable Context Menu (`m` / `Alt-Enter`), and shared `glyphst-edit` inline prompts.
- **`glyphst-plugin-editor`** — Full-pane Code & Markdown editor with `tree-sitter` syntax highlighting (Rust, JSON, Markdown) and formatted Markdown Reader mode.
- **`glyphst-engine-dylib`** — Optional Bevy-style shared library (`--features dynamic_linking`) paired with `mold` linker for ~0.2s incremental XMonad-style Rust rebuilds.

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
| **Protected Shell (Works in ALL Modes incl. Modern/Emacs/Insert)** | `Alt-h/j/k/l` | Focus adjacent split window |
| | `Alt-v` / `Alt-s` / `Alt-q` | Split side-by-side / Split stacked / Close window (buffers stay alive!) |
| | `Alt-z` | Zoom / restore active window |
| | `Alt-b` | Switch buffer (Emacs Buffer Switcher; `Ctrl-k` kills buffer) |
| | `Alt-[` / `Alt-]` | Pop back / forward in window buffer stack (e.g. Editor -> Miller) |
| | `Alt-Enter` | Open customizable Context Menu |
| | `Alt-x` / `F1` / `Ctrl-q` | Command Palette / Key Inspector / Quit |
| **Normal Navigation (Universal)** | `h/j/k/l`, `gg`, `G` | Spatial / list navigation |
| | `Enter` / `o` | Open on top of current window (stack) / Open in side-by-side split |
| | `m` | Open customizable Context Menu |
| | `,` / `.` | Cycle sort order (`name`/`mtime`/`size`/`ext`) / Toggle hidden files |
| | `v` / `y` / `p` / `d` / `r` / `a` / `/` | Mark, yank, paste, delete, rename, create, filter |
| | `?` / `:` | Context-aware Key Inspector / Command Palette |
| **Leader (`Space`, Normal Mode)** | `Space w v/s/q/z/u` | Split, close, zoom, undo window layout (`winner-undo`) |
| | `Space b b/p/n/k` | Switch, previous, next, kill buffer |
| | `Space j` | Open Background Job Manager (`c` cancel, `C` clear finished) |
| | `Space u g/b/m` | Toggle global status bar / window borders / per-window mode line |
| | `Space e m/h/e` | Live-switch shared edit scheme (`modern` / `helix` / `emacs`) |
| | `Space t` / `Space s` | Cycle theme / Inspect Plan 9 `state:///` VFS |
| **Editor Pane** | `Ctrl-s` / `Alt-p` | Save buffer / Toggle Markdown Reader mode (`.md` files) |
