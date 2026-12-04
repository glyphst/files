# `glyphst-files`

A keyboard-first, Pure XMonad-Rust extensible super-application in the **`glyphst`** family—unifying Yazi-style spatial navigation & multi-tabs, Emacs-inspired Buffer + Window + Tab + Orderless Vertico Minibuffer management, Plan 9 "everything is a file" Virtual Filesystems (`file://`, `state://`, `scratch://`, future `git://`/`mail://`), Hyprland-style Dual-Socket UNIX IPC, XMonad `--resume` compile-and-reload, and a shared multi-paradigm editing engine (`Modern` CUA / `micro`, `Helix`, `Emacs`; ready for `Emacs-Meow` and `Vim`).

## Architecture

- **`glyphst-sdk`** — Thin, zero-heavy-dependency plugin SDK (URIs, Semantic VFS traits, `FileClipboardState`, `CompletionMatcher` + fallback `SubstringMatcher`, Nerd Font icons, `TerminalCaps`, 3-layer Semantic `ThemeToken`s, GUI-ready `RowElement`s including `Image`/`ProgressBar`, `TabId`/`WindowId`/`BufferId`, `ContextMenuSpec`, `JobRecord`, `GlobalPluginHook`/`DockOverlay`, and `AppPlugin`/`PluginView`).
- **`glyphst-edit`** — Shared `ropey`-backed text engine (`SingleLine` & `MultiLine`, multi-cursor `SelectionSet`, `UndoTree`, `KillRing`) with swappable `EditScheme`s (`modern`, `helix`, `emacs`) embedded across every minibuffer prompt and code buffer.
- **`glyphst-core`** — Headless workspace kernel: Emacs-style `Tab` + `BufferStore` + tiling `Window` stack (`Alt-t`/`Alt-1..9`, `Alt-[`/`Alt-]`, zoom, winner-undo), Kernel-shared `FileClipboard`, `JobManager` with cancellation, bottom Vertico Minibuffer (`C-n`/`C-p`/`C-j`/`C-g`) with keybinding shortcut hints and live-searchable Key Inspector, dynamic Context Menu contributors, `file://` + `state:///` + `scratch:///` VFS, **Dual-Socket UNIX IPC** (`cmd.sock` JSON-RPC 2.0 + `events.sock` push stream), and **XMonad `--resume` compile-and-reload**.
- **`glyphst-plugin-files`** — Yazi-style 3-column spatial `Files` browser (independent per-pane & per-tab instances—never mirrors!), shared cross-pane/cross-tab clipboard (`y` copy, `x` cut, `p` paste), Emacs-grade conditional `.when(...)` rules, GUI-ready `RowElement` formatters, custom sorters, customizable Context Menu (`m` / `Alt-Enter`), opening `PagerView` by default on `Enter`/`l` and `EditorView` on `e`.
- **`glyphst-plugin-editor`** — `bat`/`less`-style `PagerView` (Tree-sitter highlighting, line numbers, `/` search + `n`/`N`, soft-wrap toggle `w`, overflow-gated horizontal scrolling, `q` to return, Markdown Reader toggle, `e` handoff to edit) + full-pane `EditorView` with dirty-state reload preservation.
- **`glyphst-plugin-orderless`** — Decoupled Emacs `Orderless` completion plugin (loaded by default, cleanly unloadable): out-of-order space-separated matching with `!` negation, `^` prefix, `=` exact, `~` flex fuzzy dispatchers and live match highlights across Command Palette, Buffer Switcher, and Key Inspector.
- **`glyphst-plugin-which-key`** — Decoupled Emacs-style full-width bottom Which-Key plugin with customizable delay and toggle.
- **`glyphst-ui-tui`** — Modern-terminal-first Ratatui + Crossterm TUI frontend (auto-hiding top Tab Bar, Emacs Doom Modeline + Vertico Minibuffer with shortcut pills & match highlights + minimal 1-cell split dividers, Kitty Keyboard Enhancement Protocol, DEC Mode 2026 synchronized zero-flicker rendering, Nerd Icons).
- **`glyphst-engine-dylib`** — Optional Bevy-style shared library (`--features dynamic_linking`) paired with `mold` linker for ~0.2s incremental XMonad-style Rust rebuilds.

## Running, Distribution (XMonad Launcher), IPC & Reload

```bash
# Run the stock TUI (default cwd or pass any path / URI such as `state:///`)
cargo run -p glyphst-files

# Fast incremental XMonad-style dev builds (Bevy dynamic_linking + mold, ~0.2s)
cargo build -p glyphst-files --features dynamic_linking

# Pure XMonad-Rust user customization (stock launcher auto-dispatches to ~/.local/share/glyphst-files/glyphst-files-custom!)
cargo run -p glyphst-files -- init-config
# Bypass custom build anytime:
glyphst-files --stock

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
| | `Alt-t` / `Alt-1`..`Alt-9` | New independent workspace tab / Jump directly to tab 1..9 |
| | `Alt-z` | Zoom / restore active window |
| | `Alt-b` | Switch buffer (Orderless Vertico Minibuffer; `Ctrl-k` kills buffer) |
| | `Alt-[` / `Alt-]` | Pop back / forward in window buffer stack |
| | `Alt-Enter` | Open customizable Context Menu |
| | `Alt-x` / `F1` | Minibuffer Command Palette (`M-x`, with shortcut hints) / Searchable Key Inspector |
| **Minibuffer & Completion (Vertico + Orderless)** | `Ctrl-n` / `Down` / `Tab` | Next candidate |
| | `Ctrl-p` / `Up` / `Shift-Tab` | Previous candidate |
| | `Ctrl-j` / `Enter` | Confirm / run selected command or binding |
| | `Ctrl-g` / `Esc` | Cancel minibuffer |
| | `foo bar`, `!x`, `^x`, `=x`, `~xyz` | Orderless out-of-order tokens, negation, prefix, exact, flex fuzzy |
| **Files Browser (Normal)** | `h/j/k/l`, `gg`, `G`, `gt`/`gT` | Spatial navigation & next/prev tab |
| | `Enter` / `l` | Enter directory or view file in `bat`/`less` `PagerView` |
| | `e` / `o` | Edit file directly in `EditorView` / Open in side-by-side split |
| | `v` / `y` / `x` / `p` | Mark, copy, cut, paste/move (via Kernel-shared clipboard across panes & tabs) |
| | `m` / `,` / `.` | Context Menu / Cycle sort order / Toggle hidden files |
| | `d` / `r` / `a` / `/` | Delete, rename, create, filter (in Minibuffer) |
| | `q` / `Q` | Quit (guards unsaved buffers) / Force quit immediately |
| **Pager (`bat`/`less` View)** | `j/k`, `d/u`, `f/b`, `gg/G` | Scroll lines, half-page, full-page, top/bottom |
| | `h/l` / `Left`/`Right` | Scroll horizontally (only when soft-wrap is off & lines overflow viewport) |
| | `w` | Toggle soft line wrapping |
| | `/` then `n` / `N` | Search in Minibuffer & jump next/prev match |
| | `e` / `i` | Seamlessly transition to `EditorView` at current line |
| | `r` / `Alt-p` | Toggle formatted Markdown Reader (`.md` files) |
| | `q` / `Alt-[` | Close pager and return to previous buffer (`Files`) |
| **Leader (`Space`, Normal)** | `Space Tab n/q/l/h` | New, close, next, previous workspace tab |
| | `Space w v/s/q/z/u` | Split, close, zoom, undo window layout (`winner-undo`) |
| | `Space b b/p/n/k` | Switch, previous, next, kill buffer |
| | `Space r r` | Trigger XMonad background compile & `--resume` reload |
| | `Space j` / `Space t` / `Space s` | Background Jobs / Cycle theme / Plan 9 `state:///` |
| | `Space e m/h/e` | Switch shared edit scheme (`modern` / `helix` / `emacs`) |
| | `Space q` / `Space Q` | Quit (guarded) / Force quit |
| **Editor Pane** | `Ctrl-s` / `Alt-p` | Save buffer / Toggle Markdown Reader (`.md` files) |
