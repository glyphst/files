# AGENTS.md

`glyphst-files` (Rust Edition 2024, `glyphst` family) is a keyboard-first, extensible file manager and super-application.

## Core Design Ideas

- **Pure XMonad-Rust (Compile-and-Load):** Zero TOML, zero scripting VM. Users compose themes, chrome, keymaps, conditional rules, and plugins directly in Rust (`main.rs` or user crate via `init-config`). Stock binary auto-`execve`s `$XDG_DATA_HOME/glyphst-files/glyphst-files-custom` when present; `Space r r` / `ctl reload` recompiles in background and `execve --resume`s with dirty buffers intact.
- **Emacs-Grade Customizability & Ergonomics:** Everything is pluggable and conditionally overridable (`.when(...)` dir/env rules, `CompletionMatcher` / `OrderlessPlugin`, `WhichKeyPlugin`, `ContextMenuContributor`). Buffer/Window/Tab/Vertico-Minibuffer architecture: `Tabs` → tiling `SplitNode` of `WindowId` → per-window buffer history stacks referencing a shared `BufferStore`.
- **Plan 9 "Everything is a File" (Semantic VFS):** All domains (`file://`, `state:///`, `scratch:///`, future `git://`, `mail://`, `ai://`) implement `VfsProvider` + async `MetadataFetcher` badges.
- **Yazi Spatial UX + Free-Form Plugin UIs:** `FilesPlugin` provides a 3-column spatial browser (independent per pane/tab, shared `FileClipboard`), while other plugins (`Editor`/`Pager`, future Git/Email) draw arbitrary custom UIs via `UiNode` / `RowElement`.
- **Frontend-Agnostic Kernel (GPUI-Inspired, Not Coupled):** Core & plugins render declarative `UiNode`/`RowElement` IR with semantic `ThemeToken`/`PluginToken` and `KeyStroke`; today's Ratatui TUI (`glyphst-ui-tui`) targets modern terminals (Kitty protocol, DEC 2026 sync, Nerd Icons), while leaving a clean path for a future GUI frontend.
- **Shared Multi-Paradigm Editing (`glyphst-edit`):** One `ropey`-backed `TextEditorState` (`EditTarget`) powers every prompt and code buffer (`modern`, `helix`, `emacs`; extensible for `meow`/`vim`).
- **Bevy-Style Modularity & Fast Builds:** Plugins register via `AppPlugin`/`PluginRegistrar`; `glyphst-engine-dylib` + `mold` linker enable ~0.2s incremental rebuilds (`--features dynamic_linking`).
- **Hyprland-Style Dual-Socket IPC (AI/Automation-Ready):** `cmd.sock` (JSON-RPC 2.0) + `events.sock` (push stream) + `glyphst-files ctl`.

## Hard Constraints

- **Strict Crate DAG:**
  - `glyphst-sdk`: no internal deps.
  - `glyphst-edit`: `glyphst-sdk` only.
  - `glyphst-core`: `glyphst-sdk`, `glyphst-edit` only (**never** depend on plugins or UI crates).
  - `glyphst-plugin-*`: `glyphst-sdk` (+ `glyphst-edit` if owning text inputs/editors); **never** depend on `ratatui`, `crossterm`, `gpui`, or `glyphst-core`.
  - `glyphst-ui-tui`: `glyphst-sdk`, `glyphst-core` only.
- **No static keybinding docs:** Never document keybinding tables in `README.md` or docs; keybindings are self-documented live via Key Inspector (`?` / `F1`), `WhichKeyPlugin`, and `state:///keybindings`.
- **Non-blocking I/O:** Route all FS/external I/O through `ViewCtx` → `TaskRequest` / `JobManager`.
- **Safe key routing:** Never bind plain keys globally (breaks `modern`/`insert` typing). Dispatch order (`glyphst-core/src/app.rs`): Overlay → `ShellProtected` → Chord Trie → `EditTarget` → `KeymapEngine` → `PluginView::handle_action` → `handle_shell_action`.
- **Buffer reuse:** `ViewFactory::reusable()` is `false` for independent views (`files`) and `true` for shared buffers (`editor`).
- **Crate sync:** Adding/renaming any workspace crate requires updating root `Cargo.toml`, `crates/glyphst-engine-dylib/{Cargo.toml,src/lib.rs}`, `crates/glyphst-files/Cargo.toml`, and `crates/glyphst-files/src/config_init.rs`.

## Verification

```bash
cargo clippy --workspace --all-targets -- -D warnings   # 0 warnings required
cargo test --workspace                                  # headless + Ratatui TestBackend
cargo build -p glyphst-files --features dynamic_linking # fast incremental dev build
```
