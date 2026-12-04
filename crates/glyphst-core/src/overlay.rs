use crate::keymap::ResolvedBinding;
use crate::workspace::BufferInfo;
use glyphst_edit::TextEditorState;
use glyphst_sdk::{
    ActionMeta, BufferId, ContextMenuSpec, EditorRenderData, JobRecord, TransientSpec,
};

/// Shell-owned interactive overlays (Which-Key is NO LONGER here—it's a decoupled plugin!).
pub enum ActiveOverlay {
    CommandPalette(CommandPaletteState),
    KeyInspector(KeyInspectorState),
    BufferSwitcher(BufferSwitcherState),
    ContextMenu(ContextMenuState),
    JobManager(JobOverlayState),
    Transient(TransientSpec),
}

pub struct CommandPaletteState {
    pub input: TextEditorState,
    pub selected: usize,
    pub items: Vec<ActionMeta>,
}

impl CommandPaletteState {
    pub fn new(items: Vec<ActionMeta>, scheme_id: &str) -> Self {
        Self {
            input: TextEditorState::single_line("", scheme_id)
                .with_prompt(": ")
                .with_placeholder("Type command or `open <uri>` (e.g. open state:///)"),
            selected: 0,
            items,
        }
    }

    pub fn filtered(&self) -> Vec<&ActionMeta> {
        let q = self.input.doc.text().to_lowercase();
        let mut out: Vec<&ActionMeta> = self
            .items
            .iter()
            .filter(|m| {
                q.is_empty()
                    || m.id.0.to_lowercase().contains(&q)
                    || m.description.to_lowercase().contains(&q)
                    || m.category.to_lowercase().contains(&q)
            })
            .collect();
        out.sort_by(|a, b| a.id.0.cmp(&b.id.0));
        out
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.filtered().len();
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
                .with_prompt("Buffer: ")
                .with_placeholder("Filter buffers (Enter switch, Ctrl-k kill)"),
            selected: 0,
            buffers,
        }
    }

    pub fn filtered(&self) -> Vec<&BufferInfo> {
        let q = self.input.doc.text().to_lowercase();
        self.buffers
            .iter()
            .filter(|b| {
                q.is_empty()
                    || b.title.to_lowercase().contains(&q)
                    || b.uri.to_string().to_lowercase().contains(&q)
                    || b.view_type.to_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn selected_buffer_id(&self) -> Option<BufferId> {
        self.filtered().get(self.selected).map(|b| b.id)
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.filtered().len();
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

pub struct KeyInspectorState {
    pub context_summary: String,
    pub bindings: Vec<ResolvedBinding>,
    pub scroll: usize,
}

/// Frontend-agnostic overlay snapshot for TUI / future GPUI renderers.
#[derive(Debug, Clone)]
pub enum OverlayRenderData {
    CommandPalette {
        editor: EditorRenderData,
        items: Vec<(String, String, String)>,
        selected: usize,
    },
    BufferSwitcher {
        editor: EditorRenderData,
        buffers: Vec<BufferInfo>,
        selected: usize,
    },
    ContextMenu {
        spec: ContextMenuSpec,
        selected: usize,
    },
    JobManager {
        jobs: Vec<JobRecord>,
        selected: usize,
    },
    KeyInspector {
        context_summary: String,
        rows: Vec<(String, String, String, String)>,
        scroll: usize,
    },
    Transient(TransientSpec),
}
