# `glyphst-files`

A keyboard-first, Pure XMonad-Rust extensible super-application in the **`glyphst`** family—unifying Yazi-style spatial navigation & multi-tabs, Emacs-inspired Buffer + Window + Tab + Orderless Vertico Minibuffer management, Plan 9 "everything is a file" Virtual Filesystems (`file://`, `state://`, `scratch://`, future `git://`/`mail://`), Hyprland-style Dual-Socket UNIX IPC, XMonad `--resume` compile-and-reload, and a shared multi-paradigm editing engine (`Modern` CUA / `micro`, `Helix`, `Emacs`, `Emacs-Meow`; extensible via custom Rust `EditScheme`s).

## Architecture

- **`glyphst-sdk`** — Thin, zero-heavy-dependency plugin SDK (URIs, Semantic VFS traits, `FileClipboardState`, `CompletionMatcher` + fallback `SubstringMatcher`, Nerd Font icons, `TerminalCaps`, 3-layer Semantic `ThemeToken`s, GUI-ready `RowElement`s including `Image`/`ProgressBar`, `TabId`/`WindowId`/`BufferId`, `ContextMenuSpec`, `JobRecord`, `GlobalPluginHook`/`DockOverlay`, and `AppPlugin`/`PluginView`).
- **`glyphst-edit`** — Shared `ropey`-backed text engine (`SingleLine` & `MultiLine`, multi-cursor `SelectionSet`, secondary Grab selection, `UndoTree`, `KillRing`) with swappable `EditScheme`s (`modern`, `helix`, `emacs`, `meow` with live inline expand hints & pure-Rust `MeowConfig`) embedded across every minibuffer prompt and code buffer.
- **`glyphst-core`** — Headless workspace kernel: Emacs-style `Tab` + `BufferStore` + tiling `Window` stack, Kernel-shared `FileClipboard`, `JobManager` with cancellation, bottom Vertico Minibuffer with live keybinding hints and searchable Key Inspector, dynamic Context Menu contributors, `file://` + `state:///` + `scratch:///` VFS, **Dual-Socket UNIX IPC** (`cmd.sock` JSON-RPC 2.0 + `events.sock` push stream), and **XMonad `--resume` compile-and-reload**.
- **`glyphst-plugin-files`** — Yazi-style 3-column spatial `Files` browser (independent per-pane & per-tab instances), shared cross-pane/cross-tab clipboard, Emacs-grade conditional `.when(...)` rules, GUI-ready `RowElement` formatters, custom sorters, and customizable Context Menu.
- **`glyphst-plugin-editor`** — `bat`/`less`-style `PagerView` (Tree-sitter highlighting, line numbers, search, soft-wrap toggle, overflow-gated horizontal scrolling, Markdown Reader toggle, handoff to edit) + full-pane `EditorView` with dirty-state reload preservation.
- **`glyphst-plugin-git`** — Ambient Git integration (async file & recursive folder rollup badges, modeline branch/ahead-behind/dirty indicator, Context Menu Git actions, `git://diff` column-3 preview toggle), Hybrid Spatial Magit 2-pane workbench (collapsible Status/Log/Branches lenses + live interactive diff/patch pane with hunk & visual-line staging, bottom-docked Magit Transients, Orderless pickers, dual minibuffer & split-editor commits, reflog undo, process log), and Plan 9 `git://` time-travel VFS.
- **`glyphst-plugin-orderless`** — Decoupled Emacs `Orderless` completion plugin (loaded by default, cleanly unloadable): out-of-order space-separated matching with `!` negation, `^` prefix, `=` exact, `~` flex fuzzy dispatchers and live match highlights.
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

## Shell Integration (`cd` on Quit)

`glyphst-files` supports the Yazi-compatible `--cwd-file` protocol so quitting lands your shell directly in the directory you browsed (works across `Files`, embedded `Terminal` OSC 7, `Editor`/`Pager`, `DiskUsage`, `Git`, and XMonad hot-reloads; invoke `:app.quit_no_cwd` to quit without changing your shell's working directory).

Add one line to your shell configuration (default wrapper command is `gf`; pass `--cmd <name>` to customize):

```bash
# Bash (~/.bashrc)
eval "$(glyphst-files shell-init bash)"

# Zsh (~/.zshrc)
eval "$(glyphst-files shell-init zsh)"

# Fish (~/.config/fish/config.fish)
glyphst-files shell-init fish | source

# Nushell (save and source in config.nu)
glyphst-files shell-init nushell | save -f ~/.cache/glyphst-files-init.nu
# source ~/.cache/glyphst-files-init.nu

# Elvish (~/.config/elvish/rc.elv)
eval (glyphst-files shell-init elvish | slurp)

# PowerShell ($PROFILE)
Invoke-Expression (& glyphst-files shell-init powershell | Out-String)
```
