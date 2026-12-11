use glyphst_sdk::{
    Axis, BufferId, ModelineStyle, PluginView, ShellChromeConfig, TabId, Uri, WindowBorderStyle,
    WindowId,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Recursive binary split layout tree (tiling window manager geometry).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SplitNode {
    Leaf(WindowId),
    Split {
        axis: AxisSerializable,
        ratio: u16,
        first: Box<SplitNode>,
        second: Box<SplitNode>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AxisSerializable {
    Horizontal,
    Vertical,
}

impl From<Axis> for AxisSerializable {
    fn from(value: Axis) -> Self {
        match value {
            Axis::Horizontal => Self::Horizontal,
            Axis::Vertical => Self::Vertical,
        }
    }
}

impl From<AxisSerializable> for Axis {
    fn from(value: AxisSerializable) -> Self {
        match value {
            AxisSerializable::Horizontal => Self::Horizontal,
            AxisSerializable::Vertical => Self::Vertical,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NormalizedRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Exact split cell division shared between `glyphst-core` (`RenderCtx`) and `glyphst-ui-tui`
/// (`render_split_node`) so every window's `RenderCtx` matches its rendered inner `Rect` to the
/// exact column and row. Returns `(first_len, divider_len, second_len)`.
pub fn split_two_lengths(total: u16, ratio: u16, has_divider: bool) -> (u16, u16, u16) {
    let r1 = ratio.clamp(10, 90);
    if has_divider && total >= 5 {
        let avail = total.saturating_sub(1);
        let first = ((u32::from(avail) * u32::from(r1)) / 100).max(1) as u16;
        let second = avail.saturating_sub(first);
        (first, 1, second)
    } else {
        let first = ((u32::from(total) * u32::from(r1)) / 100)
            .max(u32::from(total > 0))
            .min(u32::from(total)) as u16;
        let second = total.saturating_sub(first);
        (first, 0, second)
    }
}

impl SplitNode {
    pub fn split_leaf(&mut self, target: WindowId, axis: Axis, new_win: WindowId) -> bool {
        match self {
            SplitNode::Leaf(id) if *id == target => {
                *self = SplitNode::Split {
                    axis: axis.into(),
                    ratio: 50,
                    first: Box::new(SplitNode::Leaf(target)),
                    second: Box::new(SplitNode::Leaf(new_win)),
                };
                true
            }
            SplitNode::Leaf(_) => false,
            SplitNode::Split { first, second, .. } => {
                first.split_leaf(target, axis, new_win)
                    || second.split_leaf(target, axis, new_win)
            }
        }
    }

    pub fn remove_leaf(&mut self, target: WindowId) -> Option<WindowId> {
        match self {
            SplitNode::Leaf(_) => None,
            SplitNode::Split { first, second, .. } => {
                if matches!(**first, SplitNode::Leaf(id) if id == target) {
                    let replacement = second.clone();
                    let next_focus = replacement.first_leaf();
                    *self = *replacement;
                    return Some(next_focus);
                }
                if matches!(**second, SplitNode::Leaf(id) if id == target) {
                    let replacement = first.clone();
                    let next_focus = replacement.first_leaf();
                    *self = *replacement;
                    return Some(next_focus);
                }
                first
                    .remove_leaf(target)
                    .or_else(|| second.remove_leaf(target))
            }
        }
    }

    pub fn first_leaf(&self) -> WindowId {
        match self {
            SplitNode::Leaf(id) => *id,
            SplitNode::Split { first, .. } => first.first_leaf(),
        }
    }

    pub fn collect_leaves(&self, out: &mut Vec<WindowId>) {
        match self {
            SplitNode::Leaf(id) => out.push(*id),
            SplitNode::Split { first, second, .. } => {
                first.collect_leaves(out);
                second.collect_leaves(out);
            }
        }
    }

    /// Compute the exact inner content `(width, height)` for every visible leaf window, matching
    /// `glyphst-ui-tui`'s `render_split_node` + `render_window_frame` cell-for-cell.
    pub fn collect_inner_sizes(
        &self,
        width: u16,
        height: u16,
        chrome: &ShellChromeConfig,
        out: &mut HashMap<WindowId, (u16, u16)>,
    ) {
        match self {
            SplitNode::Leaf(id) => {
                let show_per_win_modeline = matches!(
                    chrome.modeline,
                    ModelineStyle::PerWindow | ModelineStyle::Both
                );
                let (inner_w, inner_h) = match chrome.borders {
                    WindowBorderStyle::MinimalDividers => {
                        let h = if show_per_win_modeline && height > 1 {
                            height.saturating_sub(1)
                        } else {
                            height
                        };
                        (width.max(1), h.max(1))
                    }
                    WindowBorderStyle::RoundedBorders => (
                        width.saturating_sub(2).max(1),
                        height.saturating_sub(2).max(1),
                    ),
                };
                out.insert(*id, (inner_w, inner_h));
            }
            SplitNode::Split {
                axis,
                ratio,
                first,
                second,
            } => match axis {
                AxisSerializable::Horizontal => {
                    let has_div = chrome.borders == WindowBorderStyle::MinimalDividers;
                    let (w1, _, w2) = split_two_lengths(width, *ratio, has_div);
                    first.collect_inner_sizes(w1, height, chrome, out);
                    second.collect_inner_sizes(w2, height, chrome, out);
                }
                AxisSerializable::Vertical => {
                    let (h1, _, h2) = split_two_lengths(height, *ratio, false);
                    first.collect_inner_sizes(width, h1, chrome, out);
                    second.collect_inner_sizes(width, h2, chrome, out);
                }
            },
        }
    }

    pub fn collect_rects(&self, rect: NormalizedRect, out: &mut Vec<(WindowId, NormalizedRect)>) {
        match self {
            SplitNode::Leaf(id) => out.push((*id, rect)),
            SplitNode::Split {
                axis,
                ratio,
                first,
                second,
            } => match axis {
                AxisSerializable::Horizontal => {
                    let w1 = (rect.w * (*ratio as u32)) / 100;
                    first.collect_rects(
                        NormalizedRect {
                            x: rect.x,
                            y: rect.y,
                            w: w1,
                            h: rect.h,
                        },
                        out,
                    );
                    second.collect_rects(
                        NormalizedRect {
                            x: rect.x + w1,
                            y: rect.y,
                            w: rect.w.saturating_sub(w1),
                            h: rect.h,
                        },
                        out,
                    );
                }
                AxisSerializable::Vertical => {
                    let h1 = (rect.h * (*ratio as u32)) / 100;
                    first.collect_rects(
                        NormalizedRect {
                            x: rect.x,
                            y: rect.y,
                            w: rect.w,
                            h: h1,
                        },
                        out,
                    );
                    second.collect_rects(
                        NormalizedRect {
                            x: rect.x,
                            y: rect.y + h1,
                            w: rect.w,
                            h: rect.h.saturating_sub(h1),
                        },
                        out,
                    );
                }
            },
        }
    }
}

/// Emacs-style Window: a viewport slot inside the tiling tree holding a stack of BufferIds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowState {
    pub id: WindowId,
    pub active_buffer: BufferId,
    /// Previous buffers stacked beneath `active_buffer` (pop back with `Alt-[` / `Space b p`).
    pub back_stack: Vec<BufferId>,
    /// Forward history after popping back (`Alt-]` / `Space b n`).
    pub forward_stack: Vec<BufferId>,
}

impl WindowState {
    pub fn new(id: WindowId, buffer: BufferId) -> Self {
        Self {
            id,
            active_buffer: buffer,
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
        }
    }

    pub fn push_buffer(&mut self, next: BufferId) {
        if self.active_buffer == next {
            return;
        }
        self.back_stack.push(self.active_buffer);
        if self.back_stack.len() > 64 {
            self.back_stack.remove(0);
        }
        self.forward_stack.clear();
        self.active_buffer = next;
    }

    pub fn pop_back(&mut self, valid: &HashMap<BufferId, Box<dyn PluginView>>) -> bool {
        while let Some(prev) = self.back_stack.pop() {
            if valid.contains_key(&prev) && prev != self.active_buffer {
                self.forward_stack.push(self.active_buffer);
                self.active_buffer = prev;
                return true;
            }
        }
        false
    }

    pub fn step_forward(&mut self, valid: &HashMap<BufferId, Box<dyn PluginView>>) -> bool {
        while let Some(next) = self.forward_stack.pop() {
            if valid.contains_key(&next) && next != self.active_buffer {
                self.back_stack.push(self.active_buffer);
                self.active_buffer = next;
                return true;
            }
        }
        false
    }
}

/// Independent workspace Tab (Emacs `tab-bar` / Yazi Tabs):
/// owns its own tiling split layout and windows, while sharing `BufferStore` & `FileClipboard`.
#[derive(Debug, Clone)]
pub struct TabState {
    pub id: TabId,
    pub layout: SplitNode,
    layout_history: Vec<SplitNode>,
    pub zoomed_window: Option<WindowId>,
    pub active_window: WindowId,
    pub windows: HashMap<WindowId, WindowState>,
}

impl TabState {
    pub fn new(id: TabId, win_id: WindowId, buf_id: BufferId) -> Self {
        let mut windows = HashMap::new();
        windows.insert(win_id, WindowState::new(win_id, buf_id));
        Self {
            id,
            layout: SplitNode::Leaf(win_id),
            layout_history: Vec::new(),
            zoomed_window: None,
            active_window: win_id,
            windows,
        }
    }

    pub fn effective_layout(&self) -> SplitNode {
        if let Some(zoomed) = self.zoomed_window
            && self.windows.contains_key(&zoomed)
        {
            return SplitNode::Leaf(zoomed);
        }
        self.layout.clone()
    }

    pub fn push_layout_history(&mut self) {
        self.layout_history.push(self.layout.clone());
        if self.layout_history.len() > 32 {
            self.layout_history.remove(0);
        }
    }
}

/// Summary rendered in the auto-hiding top Tab Bar (visible when `tabs.len() > 1`).
#[derive(Debug, Clone)]
pub struct TabSummary {
    pub id: TabId,
    pub index: usize,
    pub title: String,
    pub active: bool,
    pub window_count: usize,
}

/// Summary info for Buffer Switcher overlay & Plan 9 `state:///buffers`.
#[derive(Debug, Clone)]
pub struct BufferInfo {
    pub id: BufferId,
    pub view_type: String,
    pub title: String,
    pub uri: Uri,
    pub dirty: bool,
    pub active_in_focused_window: bool,
}

/// Serializable tab state stored inside `SessionSnapshot`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabSnapshot {
    pub id: TabId,
    pub layout: SplitNode,
    pub active_window: WindowId,
    pub windows: Vec<WindowState>,
}

/// Serializable workspace snapshot for XMonad-style `--resume` hot-reload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub tabs: Vec<TabSnapshot>,
    pub active_tab: usize,
    pub buffers: Vec<BufferSnapshot>,
    pub edit_scheme: String,
    pub theme_name: String,
    #[serde(default)]
    pub cwd_file: Option<std::path::PathBuf>,
}

impl SessionSnapshot {
    /// Load a serialized `--resume` snapshot JSON file and delete it afterward.
    pub fn load_and_remove(path: &std::path::Path) -> anyhow::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        let snap: Self = serde_json::from_str(&raw)?;
        let _ = std::fs::remove_file(path);
        Ok(snap)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BufferSnapshot {
    pub id: BufferId,
    pub view_type: String,
    pub uri: Uri,
    #[serde(default)]
    pub cursor_line: Option<usize>,
    #[serde(default)]
    pub dirty_content: Option<String>,
}

/// Modernized Emacs Tab + Buffer + Tiling Window manager.
/// - Buffers live independently in `buffers` and are shared across tabs & windows.
/// - Each `TabState` owns its own tiling `SplitNode` layout and per-window buffer stacks.
/// - Supports window zoom (`Alt-z`), Emacs `winner-undo` layout history, and Yazi-style multi-tabs.
pub struct Workspace {
    pub tabs: Vec<TabState>,
    pub active_tab: usize,
    pub buffers: HashMap<BufferId, Box<dyn PluginView>>,
    mru_buffers: Vec<BufferId>,
    next_tab_id: u64,
    next_window_id: u64,
    next_buffer_id: u64,
}

impl Workspace {
    pub fn new(win_id: WindowId, buf_id: BufferId, initial_view: Box<dyn PluginView>) -> Self {
        let mut buffers = HashMap::new();
        buffers.insert(buf_id, initial_view);
        let tab = TabState::new(TabId(1), win_id, buf_id);
        Self {
            tabs: vec![tab],
            active_tab: 0,
            buffers,
            mru_buffers: vec![buf_id],
            next_tab_id: 2,
            next_window_id: win_id.0 + 1,
            next_buffer_id: buf_id.0 + 1,
        }
    }

    pub fn from_restored(
        tabs: Vec<TabState>,
        active_tab: usize,
        buffers: HashMap<BufferId, Box<dyn PluginView>>,
        mru_buffers: Vec<BufferId>,
    ) -> Self {
        let next_tab_id = tabs.iter().map(|t| t.id.0).max().unwrap_or(0) + 1;
        let next_window_id = tabs
            .iter()
            .flat_map(|t| t.windows.keys().map(|w| w.0))
            .max()
            .unwrap_or(0)
            + 1;
        let next_buffer_id = buffers.keys().map(|b| b.0).max().unwrap_or(0) + 1;
        let active_tab = active_tab.min(tabs.len().saturating_sub(1));
        Self {
            tabs,
            active_tab,
            buffers,
            mru_buffers,
            next_tab_id,
            next_window_id,
            next_buffer_id,
        }
    }

    pub fn active_tab_state(&self) -> &TabState {
        &self.tabs[self.active_tab]
    }

    pub fn active_tab_state_mut(&mut self) -> &mut TabState {
        &mut self.tabs[self.active_tab]
    }

    pub fn active_window_id(&self) -> WindowId {
        self.active_tab_state().active_window
    }

    pub fn active_windows(&self) -> &HashMap<WindowId, WindowState> {
        &self.active_tab_state().windows
    }

    pub fn alloc_tab_id(&mut self) -> TabId {
        let id = TabId(self.next_tab_id);
        self.next_tab_id += 1;
        id
    }

    pub fn alloc_window_id(&mut self) -> WindowId {
        let id = WindowId(self.next_window_id);
        self.next_window_id += 1;
        id
    }

    pub fn alloc_buffer_id(&mut self) -> BufferId {
        let id = BufferId(self.next_buffer_id);
        self.next_buffer_id += 1;
        id
    }

    pub fn active_buffer_id(&self) -> Option<BufferId> {
        let tab = self.active_tab_state();
        tab.windows.get(&tab.active_window).map(|w| w.active_buffer)
    }

    pub fn active_view(&self) -> Option<&dyn PluginView> {
        let bid = self.active_buffer_id()?;
        self.buffers.get(&bid).map(|b| b.as_ref())
    }

    pub fn active_view_mut(&mut self) -> Option<&mut Box<dyn PluginView>> {
        let bid = self.active_buffer_id()?;
        self.buffers.get_mut(&bid)
    }

    pub fn effective_layout(&self) -> SplitNode {
        self.active_tab_state().effective_layout()
    }

    pub fn has_dirty_buffers(&self) -> usize {
        self.buffers.values().filter(|v| v.is_dirty()).count()
    }

    pub fn quit_guard_reasons(&self) -> Vec<String> {
        self.buffers
            .values()
            .filter_map(|v| v.quit_guard_reason())
            .collect()
    }

    pub fn shutdown_all_buffers(&mut self) {
        for view in self.buffers.values_mut() {
            view.on_kill();
        }
        self.buffers.clear();
    }

    pub fn register_buffer(&mut self, id: BufferId, view: Box<dyn PluginView>) {
        self.buffers.insert(id, view);
        self.touch_mru(id);
    }

    /// Insert a temporary preview buffer without polluting `mru_buffers` (Emacs Consult preview).
    pub fn insert_preview_buffer(&mut self, id: BufferId, view: Box<dyn PluginView>) {
        self.buffers.insert(id, view);
    }

    /// Remove a temporary preview buffer from `buffers` and `mru_buffers`.
    pub fn remove_preview_buffer(&mut self, id: BufferId) {
        if let Some(mut v) = self.buffers.remove(&id) {
            v.on_kill();
        }
        self.mru_buffers.retain(|b| *b != id);
    }

    /// Swap a window's active buffer directly without mutating `back_stack`, `forward_stack`, or MRU.
    pub fn set_window_buffer_raw(
        &mut self,
        tab_idx: usize,
        win_id: WindowId,
        buf_id: BufferId,
    ) -> bool {
        if !self.buffers.contains_key(&buf_id) {
            return false;
        }
        if let Some(tab) = self.tabs.get_mut(tab_idx)
            && let Some(win) = tab.windows.get_mut(&win_id)
        {
            win.active_buffer = buf_id;
            true
        } else {
            false
        }
    }

    /// Locate a live (non-temporary) buffer for `uri`, optionally matching `preferred_view`.
    pub fn find_real_buffer_by_uri(
        &self,
        uri: &Uri,
        preferred_view: Option<&str>,
        exclude: &[BufferId],
    ) -> Option<BufferId> {
        self.mru_buffers.iter().copied().find(|bid| {
            !exclude.contains(bid)
                && self.buffers.get(bid).is_some_and(|v| {
                    v.uri() == *uri
                        && preferred_view
                            .map(|pv| v.view_type() == pv)
                            .unwrap_or(true)
                })
        })
    }

    pub fn touch_mru(&mut self, id: BufferId) {
        self.mru_buffers.retain(|b| *b != id);
        self.mru_buffers.insert(0, id);
    }

    pub fn find_buffer_by_uri(&self, uri: &Uri, preferred_view: Option<&str>) -> Option<BufferId> {
        self.mru_buffers.iter().copied().find(|bid| {
            self.buffers.get(bid).is_some_and(|v| {
                v.uri() == *uri
                    && preferred_view
                        .map(|pv| v.view_type() == pv)
                        .unwrap_or(true)
            })
        })
    }

    /// Locate the most recently used live local `file://` `FilesView` buffer (the bottom-most Files floor).
    pub fn find_mru_local_files_buffer(&self) -> Option<BufferId> {
        self.mru_buffers.iter().copied().find(|bid| {
            self.buffers
                .get(bid)
                .is_some_and(|v| v.view_type() == "files" && v.uri().scheme() == "file")
        })
    }

    /// Replace the active window's buffer directly without pushing the previous view onto `back_stack`
    /// (used when unwinding back to the bottom-most local `FilesView` floor so `q` never bounces back).
    pub fn replace_active_window_buffer(&mut self, buf_id: BufferId) -> bool {
        if !self.buffers.contains_key(&buf_id) {
            return false;
        }
        let active_win = self.active_tab_state().active_window;
        if let Some(win) = self.active_tab_state_mut().windows.get_mut(&active_win) {
            win.active_buffer = buf_id;
            win.back_stack.clear();
            win.forward_stack.clear();
            self.touch_mru(buf_id);
            true
        } else {
            false
        }
    }

    /// Open a brand-new workspace tab displaying `buf_id` and focus it.
    pub fn new_tab(&mut self, buf_id: BufferId) -> (TabId, WindowId) {
        let tab_id = self.alloc_tab_id();
        let win_id = self.alloc_window_id();
        let tab = TabState::new(tab_id, win_id, buf_id);
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
        self.touch_mru(buf_id);
        (tab_id, win_id)
    }

    /// Close the active workspace tab (buffers remain alive in `BufferStore`).
    pub fn close_active_tab(&mut self) -> bool {
        if self.tabs.len() <= 1 {
            return false;
        }
        self.tabs.remove(self.active_tab);
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
        if let Some(bid) = self.active_buffer_id() {
            self.touch_mru(bid);
        }
        true
    }

    pub fn switch_tab(&mut self, index: usize) -> bool {
        if index >= self.tabs.len() || index == self.active_tab {
            return false;
        }
        self.active_tab = index;
        if let Some(bid) = self.active_buffer_id() {
            self.touch_mru(bid);
        }
        true
    }

    pub fn next_tab(&mut self) -> bool {
        if self.tabs.len() <= 1 {
            return false;
        }
        let next = (self.active_tab + 1) % self.tabs.len();
        self.switch_tab(next)
    }

    pub fn prev_tab(&mut self) -> bool {
        if self.tabs.len() <= 1 {
            return false;
        }
        let prev = if self.active_tab == 0 {
            self.tabs.len() - 1
        } else {
            self.active_tab - 1
        };
        self.switch_tab(prev)
    }

    pub fn tab_summaries(&self) -> Vec<TabSummary> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(idx, tab)| {
                let title = tab
                    .windows
                    .get(&tab.active_window)
                    .and_then(|w| self.buffers.get(&w.active_buffer))
                    .map(|v| v.title())
                    .unwrap_or_else(|| format!("Tab {}", idx + 1));
                TabSummary {
                    id: tab.id,
                    index: idx,
                    title,
                    active: idx == self.active_tab,
                    window_count: tab.windows.len(),
                }
            })
            .collect()
    }

    /// Push a buffer on top of the active window's stack (Emacs `switch-to-buffer` / open-on-top flow).
    pub fn show_buffer_in_active(&mut self, buf_id: BufferId) -> bool {
        if !self.buffers.contains_key(&buf_id) {
            return false;
        }
        let active_win = self.active_tab_state().active_window;
        if let Some(win) = self.active_tab_state_mut().windows.get_mut(&active_win) {
            win.push_buffer(buf_id);
            self.touch_mru(buf_id);
            true
        } else {
            false
        }
    }

    pub fn pop_buffer_in_active(&mut self) -> bool {
        let tab = &mut self.tabs[self.active_tab];
        let Some(win) = tab.windows.get_mut(&tab.active_window) else {
            return false;
        };
        let ok = win.pop_back(&self.buffers);
        if ok {
            let cur = win.active_buffer;
            self.touch_mru(cur);
        }
        ok
    }

    pub fn forward_buffer_in_active(&mut self) -> bool {
        let tab = &mut self.tabs[self.active_tab];
        let Some(win) = tab.windows.get_mut(&tab.active_window) else {
            return false;
        };
        let ok = win.step_forward(&self.buffers);
        if ok {
            let cur = win.active_buffer;
            self.touch_mru(cur);
        }
        ok
    }

    pub fn split_active_with_buffer(&mut self, axis: Axis, buf_id: BufferId) -> WindowId {
        let new_win = self.alloc_window_id();
        let tab = self.active_tab_state_mut();
        tab.push_layout_history();
        tab.zoomed_window = None;
        let active_win = tab.active_window;
        tab.windows.insert(new_win, WindowState::new(new_win, buf_id));
        tab.layout.split_leaf(active_win, axis, new_win);
        tab.active_window = new_win;
        self.touch_mru(buf_id);
        new_win
    }

    /// Close active window viewport ONLY (Emacs `delete-window`); buffers remain alive in `BufferStore`.
    pub fn close_active_window(&mut self) -> bool {
        let tab = self.active_tab_state_mut();
        if tab.windows.len() <= 1 {
            return false;
        }
        tab.push_layout_history();
        tab.zoomed_window = None;
        let closing = tab.active_window;
        if let Some(next_focus) = tab.layout.remove_leaf(closing) {
            tab.windows.remove(&closing);
            tab.active_window = next_focus;
            if let Some(bid) = self.active_buffer_id() {
                self.touch_mru(bid);
            }
            true
        } else {
            false
        }
    }

    /// Close any split windows (or inactive single-window tabs) dedicated solely to `target`
    /// (i.e. showing `target` with an empty `back_stack`), without disturbing other panes.
    pub fn close_windows_dedicated_to_buffer(&mut self, target: BufferId) -> bool {
        let mut changed = false;
        let mut tab_idx = 0;
        while tab_idx < self.tabs.len() {
            let mut dedicated_wins: Vec<WindowId> = self.tabs[tab_idx]
                .windows
                .iter()
                .filter_map(|(&wid, w)| {
                    (w.active_buffer == target && w.back_stack.is_empty()).then_some(wid)
                })
                .collect();
            dedicated_wins.sort_by_key(|w| w.0);

            for wid in dedicated_wins {
                let tab = &mut self.tabs[tab_idx];
                if tab.windows.len() > 1 {
                    tab.push_layout_history();
                    if tab.zoomed_window == Some(wid) {
                        tab.zoomed_window = None;
                    }
                    if let Some(next_focus) = tab.layout.remove_leaf(wid) {
                        tab.windows.remove(&wid);
                        if tab.active_window == wid {
                            tab.active_window = next_focus;
                        }
                        changed = true;
                    }
                }
            }

            // If an inactive tab is left with a single window solely showing `target`, close that tab too.
            let is_sole_dead_tab = self.tabs.len() > 1
                && tab_idx != self.active_tab
                && self.tabs[tab_idx].windows.len() == 1
                && self.tabs[tab_idx]
                    .windows
                    .values()
                    .next()
                    .is_some_and(|w| w.active_buffer == target && w.back_stack.is_empty());
            if is_sole_dead_tab {
                self.tabs.remove(tab_idx);
                if tab_idx < self.active_tab {
                    self.active_tab = self.active_tab.saturating_sub(1);
                }
                changed = true;
                continue;
            }
            tab_idx += 1;
        }
        if changed && let Some(bid) = self.active_buffer_id() {
            self.touch_mru(bid);
        }
        changed
    }

    /// Kill a buffer (Emacs `kill-buffer`). Any windows across any tab displaying it pop back or fall back.
    pub fn kill_buffer(&mut self, target: BufferId) -> Result<(), String> {
        if self.buffers.len() <= 1 {
            return Err("Cannot kill the last remaining buffer".into());
        }
        if !self.buffers.contains_key(&target) {
            return Err("Buffer not found".into());
        }
        if let Some(mut v) = self.buffers.remove(&target) {
            v.on_kill();
        }
        self.mru_buffers.retain(|b| *b != target);
        let fallback = self.mru_buffers[0];

        for tab in &mut self.tabs {
            for win in tab.windows.values_mut() {
                win.back_stack.retain(|b| *b != target);
                win.forward_stack.retain(|b| *b != target);
                if win.active_buffer == target && !win.pop_back(&self.buffers) {
                    win.active_buffer = fallback;
                }
            }
        }
        Ok(())
    }

    pub fn toggle_zoom(&mut self) -> bool {
        let tab = self.active_tab_state_mut();
        if tab.zoomed_window == Some(tab.active_window) {
            tab.zoomed_window = None;
            false
        } else if tab.windows.len() > 1 {
            tab.zoomed_window = Some(tab.active_window);
            true
        } else {
            false
        }
    }

    /// Emacs `winner-undo`: restore previous split layout in the active tab.
    pub fn undo_layout(&mut self) -> bool {
        let tab = self.active_tab_state_mut();
        while let Some(prev) = tab.layout_history.pop() {
            let mut leaves = Vec::new();
            prev.collect_leaves(&mut leaves);
            if leaves.iter().all(|w| tab.windows.contains_key(w)) {
                tab.layout = prev;
                tab.zoomed_window = None;
                if !leaves.contains(&tab.active_window) {
                    tab.active_window = tab.layout.first_leaf();
                }
                return true;
            }
        }
        false
    }

    pub fn focus_direction(&mut self, dx: i32, dy: i32) -> bool {
        let tab = self.active_tab_state_mut();
        tab.zoomed_window = None;
        let mut rects = Vec::new();
        tab.layout.collect_rects(
            NormalizedRect {
                x: 0,
                y: 0,
                w: 1000,
                h: 1000,
            },
            &mut rects,
        );
        let Some((_, cur)) = rects
            .iter()
            .find(|(id, _)| *id == tab.active_window)
            .copied()
        else {
            return false;
        };
        let cx = (cur.x + cur.w / 2) as i64;
        let cy = (cur.y + cur.h / 2) as i64;

        let mut best: Option<(i64, WindowId)> = None;
        for (id, r) in rects {
            if id == tab.active_window {
                continue;
            }
            let rx = (r.x + r.w / 2) as i64;
            let ry = (r.y + r.h / 2) as i64;
            let vx = rx - cx;
            let vy = ry - cy;
            let ok = (dx < 0 && vx < 0)
                || (dx > 0 && vx > 0)
                || (dy < 0 && vy < 0)
                || (dy > 0 && vy > 0);
            if !ok {
                continue;
            }
            let dist = vx * vx + vy * vy;
            if best.map(|(d, _)| dist < d).unwrap_or(true) {
                best = Some((dist, id));
            }
        }
        if let Some((_, target)) = best {
            tab.active_window = target;
            if let Some(bid) = self.active_buffer_id() {
                self.touch_mru(bid);
            }
            true
        } else {
            false
        }
    }

    pub fn list_buffers(&self) -> Vec<BufferInfo> {
        let active_bid = self.active_buffer_id();
        self.mru_buffers
            .iter()
            .filter_map(|bid| {
                let v = self.buffers.get(bid)?;
                Some(BufferInfo {
                    id: *bid,
                    view_type: v.view_type().to_string(),
                    title: v.title(),
                    uri: v.uri(),
                    dirty: v.is_dirty(),
                    active_in_focused_window: Some(*bid) == active_bid,
                })
            })
            .collect()
    }

    pub fn snapshot(&self, edit_scheme: &str, theme_name: &str) -> SessionSnapshot {
        let tabs: Vec<TabSnapshot> = self
            .tabs
            .iter()
            .map(|tab| {
                let mut windows: Vec<WindowState> = tab.windows.values().cloned().collect();
                windows.sort_by_key(|w| w.id.0);
                TabSnapshot {
                    id: tab.id,
                    layout: tab.layout.clone(),
                    active_window: tab.active_window,
                    windows,
                }
            })
            .collect();
        let mut buffers: Vec<BufferSnapshot> = self
            .buffers
            .iter()
            .map(|(id, v)| BufferSnapshot {
                id: *id,
                view_type: v.view_type().to_string(),
                uri: v.uri(),
                cursor_line: v.cursor_line(),
                dirty_content: v.export_dirty_content(),
            })
            .collect();
        buffers.sort_by_key(|b| b.id.0);
        SessionSnapshot {
            tabs,
            active_tab: self.active_tab,
            buffers,
            edit_scheme: edit_scheme.to_string(),
            theme_name: theme_name.to_string(),
            cwd_file: None,
        }
    }
}
