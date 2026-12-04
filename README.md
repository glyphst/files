# `glyphst-files`

A keyboard-first, Pure XMonad-Rust extensible super-application in the **`glyphst`** family—unifying Yazi-style spatial navigation, Emacs-inspired Buffer + Window + Minibuffer management, Plan 9 "everything is a file" Virtual Filesystems (`file://`, `state://`, `scratch://`, future `git://`/`mail://`), Hyprland-style Dual-Socket UNIX IPC, XMonad `--resume` compile-and-reload, and a shared multi-paradigm editing engine (`Modern` CUA / `micro`, `Helix`, `Emacs`; ready for `Emacs-Meow` and `Vim`).

## Architecture

- **`glyphst-sdk`** — Thin, zero-heavy-dependency plugin SDK (URIs, Semantic VFS traits, Nerd Font icons, `TerminalCaps`, 3-layer Semantic `ThemeToken`s, GUI-ready `RowElement`s including `Image`/`ProgressBar`, `WindowId`/`BufferId`, `ContextMenuSpec`, `JobRecord`, `GlobalPluginHook`/`DockOverlay`, and `AppPlugin`/`PluginView`).
- **`glyphst-edit`** — Shared `ropey`-backed text engine (`SingleLine` & `MultiLine`, multi-cursor `SelectionSet`, `UndoTree`, `KillRing`) with swappable `EditScheme`s (`modern`, `helix`, `emacs`) embedded across every minibuffer prompt and code buffer.
- **`glyphst-core`** — Headless workspace kernel: Emacs-style `BufferStore` + tiling `Window` stack (`Alt-[`/`Alt-]`, zoom, winner-undo), `JobManager` with cancellation, bottom Vertico Minibuffer (`C-n`/`C-p`/`C-j`/`C-g`), dynamic Context Menu contributors, `file://` + `state:///` + `scratch:///` VFS, **Dual-Socket UNIX IPC** (`cmd.sock` JSON-RPC 2.0 + `events.sock` push stream), and **XMonad `--resume` compile-and-reload**.
- **`glyphst-plugin-which-key`** — Decoupled Emacs-style full-width bottom Which-Key plugin with customizable delay and toggle.
- **`glyphst-ui-tui`** — Modern-terminal-first Ratatui + Crossterm TUI frontend (Emacs Doom Modeline + Vertico Minibuffer + minimal 1-cell split dividers, Kitty Keyboard Enhancement Protocol, DEC Mode 2026 synchronized zero-flicker rendering, Nerd Icons).
- **`glyphst-plugin-miller`** — Yazi-style 3-column spatial browser with Emacs-grade conditional `.when(...)` rules, GUI-ready `RowElement` formatters, custom sorters, customizable Context Menu (`m` / `Alt-Enter`), opening `PagerView` by default on `Enter`/`l` and `EditorView` on `e`.
- **`glyphst-plugin-editor`** — `bat`/`less`-style `PagerView` (Tree-sitter highlighting, line numbers, `/` search + `n`/`N`, smart `h` pop-back, Markdown Reader toggle, `e` handoff to edit) + full-pane `EditorView` with dirty-state reload preservation.
- **`glyphst-engine-dylib`** — Optional Bevy-style shared library (`--features dynamic_linking`) paired with `mold` linker for ~0.2s incremental XMonad-style Rust rebuilds.

## Running, IPC Control & XMonad Reload

```bash
# Run the TUI (default cwd or pass any path / URI such as `state:///`)
cargo run -p glyphst-files

# Fast incremental XMonad-style dev builds (Bevy dynamic_linking + mold, ~0.2s)
cargo build -p glyphst-files --features dynamic_linking

# Hyprland-style Dual-Socket UNIX IPC CLI (`ctl`)
cargo run -p glyphst-files -- ctl ping
cargo run -p glyphst-files -- ctl query state:///buffers
cargo run -p glyphst-files -- ctl list state:///
cargo run -p glyphst-files -- ctl dispatch theme.cycle
cargo run -p glyphst-files -- ctl open README.md --view pager --split
cargo run -p glyphst-files -- ctl events     # live JSON event stream
cargo run -p glyphst-files -- ctl reload     # background cargo build + --resume execve

# Full workspace test suite
cargo test --workspace
```

## Keybindings Quick Reference

| Scope | Key | Action |
| :--- | :--- | :--- |
| **Protected Shell (Always Active incl. Modern/Emacs/Insert)** | `Alt-h/j/k/l` | Focus adjacent split window |
| | `Alt-v` / `Alt-s` / `Alt-q` | Split side-by-side / Split stacked / Close window (buffers stay alive) |
| | `Alt-z` | Zoom / restore active window |
| | `Alt-b` | Switch buffer (Vertico Minibuffer; `Ctrl-k` kills buffer) |
| | `Alt-[` / `Alt-]` | Pop back / forward in window buffer stack |
| | `Alt-Enter` | Open customizable Context Menu |
| | `Alt-x` / `F1` / `Ctrl-q` | Minibuffer Command Palette (`M-x`) / Key Inspector / Quit |
| **Minibuffer & Completion (Vertico)** | `Ctrl-n` / `Down` / `Tab` | Next candidate |
| | `Ctrl-p` / `Up` / `Shift-Tab` | Previous candidate |
| | `Ctrl-j` / `Enter` | Confirm / run |
| | `Ctrl-g` / `Esc` | Cancel minibuffer |
| **Miller File Browser (Normal)** | `h/j/k/l`, `gg`, `G` | Spatial navigation |
| | `Enter` / `l` | Enter directory or view file in `bat`/`less` `PagerView` |
| | `e` / `o` | Edit file directly in `EditorView` / View in side-by-side split |
| | `m` / `,` / `.` | Context Menu / Cycle sort order / Toggle hidden files |
| | `v` / `y` / `p` / `d` / `r` / `a` / `/` | Mark, yank, paste, delete, rename, create, filter (in Minibuffer) |
| **Pager (`bat`/`less` View)** | `j/k`, `d/u`, `f/b`, `gg/G` | Scroll lines, half-page, full-page, top/bottom |
| | `/` then `n` / `N` | Search in Minibuffer & jump next/prev match |
| | `e` / `i` | Seamlessly transition to `EditorView` at current line |
| | `r` / `Alt-p` | Toggle formatted Markdown Reader (`.md` files) |
| | `q` / `h` (at col 0) / `Alt-[` | Pop straight back to Miller |
| **Leader (`Space`, Normal)** | `Space w v/s/q/z/u` | Split, close, zoom, undo window layout (`winner-undo`) |
| | `Space b b/p/n/k` | Switch, previous, next, kill buffer |
| | `Space r r` | Trigger XMonad background compile & `--resume` reload |
| | `Space j` / `Space t` / `Space s` | Background Jobs / Cycle theme / Plan 9 `state:///` |
| | `Space e m/h/e` | Switch shared edit scheme (`modern` / `helix` / `emacs`) |
| **Editor Pane** | `Ctrl-s` / `Alt-p` | Save buffer / Toggle Markdown Reader (`.md` files) |
