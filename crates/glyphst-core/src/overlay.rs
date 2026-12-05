use crate::keymap::ResolvedBinding;
use crate::workspace::BufferInfo;
use glyphst_edit::TextEditorState;
use glyphst_sdk::{
    ActionInvocation, ActionMeta, BufferId, CompletionCandidate, CompletionMatch,
    CompletionMatcher, ContextMenuSpec, EditorRenderData, JobRecord, PickerItem, PickerSpec,
    TransientSpec,
};
use serde_json::json;

/// Shell-owned interactive overlays.
/// `CommandPalette`, `BufferSwitcher`, `KeyInspector`, and `Picker` all render bottom-anchored as
/// Emacs Vertico Minibuffers filtered by the active `CompletionMatcher` (e.g. `OrderlessPlugin`);
/// `Transient` docks cleanly at the bottom above the modeline; `ContextMenu` and `JobManager` render as popups.
pub enum ActiveOverlay {
    CommandPalette(CommandPaletteState),
    BufferSwitcher(BufferSwitcherState),
    KeyInspector(KeyInspectorState),
    Picker(PickerState),
    ContextMenu(ContextMenuState),
    JobManager(JobOverlayState),
    Transient(TransientState),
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
}

pub struct JobOverlayState {
    pub selected: usize,
}

#[derive(Debug, Clone)]
pub struct VerticoRow {
    pub primary: String,
    pub tag: String,
    pub detail: String,
    /// Optional active keybinding shortcut pill rendered in Vertico (Emacs Marginalia style).
    pub shortcut: Option<String>,
    /// Matched char ranges `(start, end)` inside `primary` for Orderless match highlighting.
    pub primary_highlights: Vec<(usize, usize)>,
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
        editor: EditorRenderData,
        rows: Vec<VerticoRow>,
        selected: usize,
        total_count: usize,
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
