use crate::keymap::ResolvedBinding;
use crate::workspace::BufferInfo;
use glyphst_edit::TextEditorState;
use glyphst_sdk::{
    ActionInvocation, ActionMeta, BufferId, CompletionCandidate, CompletionMatch,
    CompletionMatcher, ContextMenuSpec, EditorRenderData, JobRecord, LivePickerItem,
    LivePickerView, PickerItem, PickerLayout, PickerSession, PickerSpec, PreviewMode,
    PreviewTarget, TransientSpec, Uri, WindowId,
};
use serde_json::json;
use std::collections::HashMap;
use std::time::Instant;

/// Shell-owned interactive overlays.
/// `CommandPalette`, `BufferSwitcher`, `KeyInspector`, `Picker`, and `LivePicker` all render bottom-anchored
/// as Emacs Vertico Minibuffers filtered by the active `CompletionMatcher` (e.g. `OrderlessPlugin`);
/// `Transient` docks cleanly at the bottom above the modeline; `ContextMenu` and `JobManager` render as popups.
pub enum ActiveOverlay {
    CommandPalette(CommandPaletteState),
    BufferSwitcher(BufferSwitcherState),
    KeyInspector(KeyInspectorState),
    Picker(PickerState),
    LivePicker(Box<LivePickerState>),
    ContextMenu(ContextMenuState),
    JobManager(JobOverlayState),
    Transient(TransientState),
}

/// Snapshot & lifecycle manager for Emacs Consult-style live candidate previews in the active window.
pub struct LivePreviewController {
    pub orig_tab: usize,
    pub orig_window: WindowId,
    pub orig_buffer: BufferId,
    pub orig_cursor_line: Option<usize>,
    /// Original cursor lines of pre-existing buffers temporarily scrolled during preview.
    pub saved_buffer_lines: HashMap<BufferId, Option<usize>>,
    /// Temporary preview buffers created exclusively for preview (LRU-capped, pruned on cancel/commit).
    pub temp_buffers: Vec<BufferId>,
    /// Reuse map `(uri, preferred_view)` -> temporary preview `BufferId`.
    pub temp_by_uri: HashMap<(Uri, Option<String>), BufferId>,
    /// Currently displayed preview target (avoids redundant reloads when unchanged).
    pub applied: Option<PreviewTarget>,
    /// Debounced preview scheduled to fire at `Instant`.
    pub pending: Option<(PreviewTarget, Instant)>,
}

impl LivePreviewController {
    pub fn new(
        orig_tab: usize,
        orig_window: WindowId,
        orig_buffer: BufferId,
        orig_cursor_line: Option<usize>,
    ) -> Self {
        Self {
            orig_tab,
            orig_window,
            orig_buffer,
            orig_cursor_line,
            saved_buffer_lines: HashMap::new(),
            temp_buffers: Vec::new(),
            temp_by_uri: HashMap::new(),
            applied: None,
            pending: None,
        }
    }

    pub fn is_temp(&self, bid: BufferId) -> bool {
        self.temp_buffers.contains(&bid)
    }
}

/// Active plugin-driven interactive Vertico / Consult minibuffer session.
pub struct LivePickerState {
    pub session: Box<dyn PickerSession>,
    pub input: TextEditorState,
    pub selected: usize,
    pub preview_mode: PreviewMode,
    pub preview: Option<LivePreviewController>,
    pub cached_view: LivePickerView,
}

impl LivePickerState {
    pub fn new(
        session: Box<dyn PickerSession>,
        scheme_id: &str,
        preview: Option<LivePreviewController>,
        matcher: &dyn CompletionMatcher,
    ) -> Self {
        let initial = session.initial_input();
        let preview_mode = session.preview_mode();
        let input = TextEditorState::single_line(&initial, scheme_id)
            .with_prompt(session.prompt())
            .with_placeholder(session.placeholder());
        let cached_view = session.view(&initial, matcher);
        let initial_sel = cached_view
            .initial_selected
            .unwrap_or(0)
            .min(cached_view.items.len().saturating_sub(1));
        Self {
            session,
            input,
            selected: initial_sel,
            preview_mode,
            preview,
            cached_view,
        }
    }

    pub fn query(&self) -> String {
        self.input.doc.text()
    }

    pub fn cursor_at_end(&self) -> bool {
        self.input.doc.selections().primary().head >= self.input.doc.len_chars()
    }

    pub fn refresh_view(&mut self, matcher: &dyn CompletionMatcher, reset_selection: bool) {
        let q = self.input.doc.text();
        self.cached_view = self.session.view(&q, matcher);
        let len = self.cached_view.items.len();
        if len == 0 {
            self.selected = 0;
        } else if reset_selection {
            self.selected = self
                .cached_view
                .initial_selected
                .unwrap_or(0)
                .min(len.saturating_sub(1));
        } else if self.selected >= len {
            self.selected = len - 1;
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.cached_view.items.len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
    }

    pub fn scroll_selection(&mut self, delta: isize) -> bool {
        let len = self.cached_view.items.len();
        if len == 0 {
            self.selected = 0;
            return false;
        }
        let next = (self.selected as isize + delta).clamp(0, (len - 1) as isize) as usize;
        let changed = next != self.selected;
        self.selected = next;
        changed
    }

    /// Jump to the first candidate of the next (`forward == true`) or previous (`forward == false`)
    /// contiguous group, wrapping around (Emacs `vertico-next-group` / `vertico-previous-group`).
    pub fn move_group(&mut self, forward: bool) {
        let items = &self.cached_view.items;
        if items.is_empty() {
            self.selected = 0;
            return;
        }
        let mut group_starts: Vec<usize> = Vec::new();
        let mut last_group: Option<Option<&str>> = None;
        for (idx, item) in items.iter().enumerate() {
            let g = item.group.as_deref();
            if last_group != Some(g) {
                group_starts.push(idx);
                last_group = Some(g);
            }
        }
        if group_starts.len() <= 1 {
            return;
        }
        let cur = self.selected.min(items.len() - 1);
        let cur_grp = group_starts
            .iter()
            .rposition(|&start| start <= cur)
            .unwrap_or(0);
        let next_grp = if forward {
            (cur_grp + 1) % group_starts.len()
        } else {
            (cur_grp + group_starts.len() - 1) % group_starts.len()
        };
        self.selected = group_starts[next_grp];
    }

    pub fn selected_item(&self) -> Option<&LivePickerItem> {
        self.cached_view.items.get(self.selected)
    }

    pub fn selected_preview(&self) -> Option<PreviewTarget> {
        self.selected_item().and_then(|item| item.preview.clone())
    }

    pub fn next_wakeup(&self) -> Option<Instant> {
        let session_wake = self.session.next_wakeup();
        let preview_wake = self
            .preview
            .as_ref()
            .and_then(|p| p.pending.as_ref().map(|(_, at)| *at));
        match (session_wake, preview_wake) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

pub struct TransientState {
    pub spec: TransientSpec,
    pub pending_prefix: String,
}

impl TransientState {
    pub fn new(spec: TransientSpec) -> Self {
        Self {
            spec,
            pending_prefix: String::new(),
        }
    }
}

pub struct PickerState {
    pub spec: PickerSpec,
    pub input: TextEditorState,
    pub selected: usize,
}

impl PickerState {
    pub fn new(spec: PickerSpec, scheme_id: &str) -> Self {
        let input = TextEditorState::single_line("", scheme_id)
            .with_prompt(spec.prompt.clone())
            .with_placeholder(spec.placeholder.clone());
        Self {
            spec,
            input,
            selected: 0,
        }
    }

    pub fn filtered<'a>(
        &'a self,
        matcher: &dyn CompletionMatcher,
    ) -> Vec<(&'a PickerItem, CompletionMatch)> {
        let query = self.input.doc.text();
        let query_empty = query.trim().is_empty();
        let mut out: Vec<(usize, &PickerItem, CompletionMatch)> = self
            .spec
            .items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                let cand = CompletionCandidate {
                    primary: &item.primary,
                    tag: &item.tag,
                    detail: &item.detail,
                };
                matcher.score(&query, &cand).map(|m| (idx, item, m))
            })
            .collect();

        if !query_empty {
            out.sort_by(|(ia, _, ma), (ib, _, mb)| {
                mb.score.cmp(&ma.score).then_with(|| ia.cmp(ib))
            });
        }
        out.into_iter().map(|(_, item, m)| (item, m)).collect()
    }

    pub fn selected_action(
        &self,
        matcher: &dyn CompletionMatcher,
    ) -> Option<ActionInvocation> {
        if let Some((item, _)) = self.filtered(matcher).get(self.selected) {
            return Some(item.action.clone());
        }
        let raw = self.input.doc.text().trim().to_string();
        if !raw.is_empty()
            && let Some(ref fallback) = self.spec.fallback_action
        {
            return Some(ActionInvocation::with_args(
                fallback.clone(),
                json!({ "input": raw }),
            ));
        }
        None
    }

    pub fn move_selection(&mut self, delta: isize, matcher: &dyn CompletionMatcher) {
        let len = self.filtered(matcher).len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
    }

    pub fn scroll_selection(&mut self, delta: isize, matcher: &dyn CompletionMatcher) {
        let len = self.filtered(matcher).len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).clamp(0, (len - 1) as isize) as usize;
    }
}

pub struct CommandPaletteEntry {
    pub meta: ActionMeta,
    pub shortcut: Option<String>,
}

pub struct CommandPaletteState {
    pub input: TextEditorState,
    pub selected: usize,
    pub items: Vec<CommandPaletteEntry>,
}

impl CommandPaletteState {
    pub fn new(items: Vec<CommandPaletteEntry>, scheme_id: &str) -> Self {
        Self {
            input: TextEditorState::single_line("", scheme_id)
                .with_prompt("M-x ")
                .with_placeholder("Command or `open <uri>` (Orderless, C-n/C-p, Ret)"),
            selected: 0,
            items,
        }
    }

    pub fn filtered<'a>(
        &'a self,
        matcher: &dyn CompletionMatcher,
    ) -> Vec<(&'a CommandPaletteEntry, CompletionMatch)> {
        let query = self.input.doc.text();
        let query_empty = query.trim().is_empty();
        let mut out: Vec<(&CommandPaletteEntry, CompletionMatch)> = self
            .items
            .iter()
            .filter_map(|entry| {
                let detail = match &entry.shortcut {
                    Some(sc) => format!("{}  {}", entry.meta.description, sc),
                    None => entry.meta.description.clone(),
                };
                let cand = CompletionCandidate {
                    primary: &entry.meta.id.0,
                    tag: &entry.meta.category,
                    detail: &detail,
                };
                matcher.score(&query, &cand).map(|m| (entry, m))
            })
            .collect();

        if query_empty {
            out.sort_by(|(a, _), (b, _)| a.meta.id.0.cmp(&b.meta.id.0));
        } else {
            out.sort_by(|(a, ma), (b, mb)| {
                mb.score
                    .cmp(&ma.score)
                    .then_with(|| a.meta.id.0.cmp(&b.meta.id.0))
            });
        }
        out
    }

    pub fn move_selection(&mut self, delta: isize, matcher: &dyn CompletionMatcher) {
        let len = self.filtered(matcher).len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
    }

    pub fn scroll_selection(&mut self, delta: isize, matcher: &dyn CompletionMatcher) {
        let len = self.filtered(matcher).len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).clamp(0, (len - 1) as isize) as usize;
    }
}

pub struct BufferSwitcherState {
    pub input: TextEditorState,
    pub selected: usize,
    pub buffers: Vec<BufferInfo>,
}

impl BufferSwitcherState {
    pub fn new(buffers: Vec<BufferInfo>, scheme_id: &str) -> Self {
        Self {
            input: TextEditorState::single_line("", scheme_id)
                .with_prompt("Switch to buffer: ")
                .with_placeholder("Filter (C-n/C-p select, Ret open, C-k kill)"),
            selected: 0,
            buffers,
        }
    }

    pub fn filtered<'a>(
        &'a self,
        matcher: &dyn CompletionMatcher,
    ) -> Vec<(&'a BufferInfo, CompletionMatch)> {
        let query = self.input.doc.text();
        let query_empty = query.trim().is_empty();
        let mut out: Vec<(usize, &BufferInfo, CompletionMatch)> = self
            .buffers
            .iter()
            .enumerate()
            .filter_map(|(idx, b)| {
                let uri_str = b.uri.to_string();
                let cand = CompletionCandidate {
                    primary: &b.title,
                    tag: &b.view_type,
                    detail: &uri_str,
                };
                matcher.score(&query, &cand).map(|m| (idx, b, m))
            })
            .collect();

        if !query_empty {
            out.sort_by(|(ia, _, ma), (ib, _, mb)| mb.score.cmp(&ma.score).then_with(|| ia.cmp(ib)));
        }
        out.into_iter().map(|(_, b, m)| (b, m)).collect()
    }

    pub fn selected_buffer_id(&self, matcher: &dyn CompletionMatcher) -> Option<BufferId> {
        self.filtered(matcher)
            .get(self.selected)
            .map(|(b, _)| b.id)
    }

    pub fn move_selection(&mut self, delta: isize, matcher: &dyn CompletionMatcher) {
        let len = self.filtered(matcher).len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
    }

    pub fn scroll_selection(&mut self, delta: isize, matcher: &dyn CompletionMatcher) {
        let len = self.filtered(matcher).len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).clamp(0, (len - 1) as isize) as usize;
    }
}

pub struct KeyInspectorEntry {
    pub binding: ResolvedBinding,
    pub description: String,
    pub primary_display: String,
}

/// Live-searchable Key Inspector (Emacs `counsel-descbinds` style) rendered in Vertico Minibuffer!
pub struct KeyInspectorState {
    pub context_summary: String,
    pub input: TextEditorState,
    pub selected: usize,
    pub entries: Vec<KeyInspectorEntry>,
}

impl KeyInspectorState {
    pub fn new(
        context_summary: String,
        entries: Vec<KeyInspectorEntry>,
        scheme_id: &str,
    ) -> Self {
        Self {
            context_summary,
            input: TextEditorState::single_line("", scheme_id)
                .with_prompt("Keys: ")
                .with_placeholder("Search key or command (C-n/C-p select, Ret run, Esc close)"),
            selected: 0,
            entries,
        }
    }

    pub fn filtered<'a>(
        &'a self,
        matcher: &dyn CompletionMatcher,
    ) -> Vec<(&'a KeyInspectorEntry, CompletionMatch)> {
        let query = self.input.doc.text();
        let query_empty = query.trim().is_empty();
        let mut out: Vec<(usize, &KeyInspectorEntry, CompletionMatch)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(idx, e)| {
                let detail = format!("{}  ({})", e.description, e.binding.context);
                let cand = CompletionCandidate {
                    primary: &e.primary_display,
                    tag: &e.binding.source,
                    detail: &detail,
                };
                matcher.score(&query, &cand).map(|m| (idx, e, m))
            })
            .collect();

        if !query_empty {
            out.sort_by(|(ia, _, ma), (ib, _, mb)| mb.score.cmp(&ma.score).then_with(|| ia.cmp(ib)));
        }
        out.into_iter().map(|(_, e, m)| (e, m)).collect()
    }

    pub fn move_selection(&mut self, delta: isize, matcher: &dyn CompletionMatcher) {
        let len = self.filtered(matcher).len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
    }

    pub fn scroll_selection(&mut self, delta: isize, matcher: &dyn CompletionMatcher) {
        let len = self.filtered(matcher).len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).clamp(0, (len - 1) as isize) as usize;
    }
}

pub struct ContextMenuState {
    pub spec: ContextMenuSpec,
    pub selected: usize,
}

impl ContextMenuState {
    pub fn new(spec: ContextMenuSpec) -> Self {
        Self { spec, selected: 0 }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.spec.items.len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
    }

    pub fn scroll_selection(&mut self, delta: isize) {
        let len = self.spec.items.len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).clamp(0, (len - 1) as isize) as usize;
    }
}

pub struct JobOverlayState {
    pub selected: usize,
}

#[derive(Debug, Clone)]
pub struct VerticoRow {
    pub primary: String,
    pub tag: String,
    pub detail: String,
    /// Optional active keybinding shortcut or Marginalia annotation pill rendered in Vertico.
    pub shortcut: Option<String>,
    /// Optional Consult source/section group header (e.g. `"Buffers"`, `"Recent"`, `"src/main.rs"`).
    pub group: Option<String>,
    /// Matched char ranges `(start, end)` inside `group` for group-title match highlighting.
    pub group_highlights: Vec<(usize, usize)>,
    /// Matched char ranges `(start, end)` inside `primary` for Orderless match highlighting.
    pub primary_highlights: Vec<(usize, usize)>,
    /// Matched char ranges `(start, end)` inside `detail` for search/Orderless match highlighting.
    pub detail_highlights: Vec<(usize, usize)>,
    pub active_mark: bool,
}

/// Unified bottom Emacs/Nvim Echo Area & Vertico Minibuffer render state.
#[derive(Debug, Clone)]
pub enum MinibufferRenderData {
    Echo {
        message: Option<(String, bool)>,
        pending_chord: Option<String>,
    },
    InlinePrompt(EditorRenderData),
    Vertico {
        title: String,
        status_badge: Option<String>,
        hint: Option<String>,
        editor: EditorRenderData,
        rows: Vec<VerticoRow>,
        selected: usize,
        total_count: usize,
        layout: PickerLayout,
    },
}

/// Modal & docked overlays rendered over the workspace (Context Menu, Job Manager, Bottom-Docked Transient).
#[derive(Debug, Clone)]
pub enum OverlayRenderData {
    ContextMenu {
        spec: ContextMenuSpec,
        selected: usize,
    },
    JobManager {
        jobs: Vec<JobRecord>,
        selected: usize,
    },
    Transient {
        spec: TransientSpec,
        pending_prefix: String,
    },
}
