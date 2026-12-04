use glyphst_sdk::{Axis, BufferId, PluginView, Uri, WindowId};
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

/// Serializable workspace snapshot prepared for Phase D XMonad-style `--resume` reload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub layout: SplitNode,
    pub active_window: WindowId,
    pub windows: Vec<WindowState>,
    pub buffers: Vec<BufferSnapshot>,
    pub edit_scheme: String,
    pub theme_name: String,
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

/// Modernized Emacs Buffer + Tiling Window manager.
/// - Buffers live independently in `buffers` and outlive individual windows.
/// - Windows tile in `layout` and maintain per-window back/forward buffer stacks (`open on top`).
/// - Supports window zoom (`Alt-z`) and Emacs `winner-undo` layout history.
pub struct Workspace {
    pub layout: SplitNode,
    layout_history: Vec<SplitNode>,
    pub zoomed_window: Option<WindowId>,
    pub active_window: WindowId,
    pub windows: HashMap<WindowId, WindowState>,
    pub buffers: HashMap<BufferId, Box<dyn PluginView>>,
    mru_buffers: Vec<BufferId>,
    next_window_id: u64,
    next_buffer_id: u64,
}

impl Workspace {
    pub fn new(win_id: WindowId, buf_id: BufferId, initial_view: Box<dyn PluginView>) -> Self {
        let mut windows = HashMap::new();
        windows.insert(win_id, WindowState::new(win_id, buf_id));
        let mut buffers = HashMap::new();
        buffers.insert(buf_id, initial_view);
        Self {
            layout: SplitNode::Leaf(win_id),
            layout_history: Vec::new(),
            zoomed_window: None,
            active_window: win_id,
            windows,
            buffers,
            mru_buffers: vec![buf_id],
            next_window_id: win_id.0 + 1,
            next_buffer_id: buf_id.0 + 1,
        }
    }

    pub fn from_restored(
        layout: SplitNode,
        active_window: WindowId,
        windows: HashMap<WindowId, WindowState>,
        buffers: HashMap<BufferId, Box<dyn PluginView>>,
        mru_buffers: Vec<BufferId>,
    ) -> Self {
        let next_window_id = windows.keys().map(|w| w.0).max().unwrap_or(0) + 1;
        let next_buffer_id = buffers.keys().map(|b| b.0).max().unwrap_or(0) + 1;
        Self {
            layout,
            layout_history: Vec::new(),
            zoomed_window: None,
            active_window,
            windows,
            buffers,
            mru_buffers,
            next_window_id,
            next_buffer_id,
        }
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
        self.windows
            .get(&self.active_window)
            .map(|w| w.active_buffer)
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
        if let Some(zoomed) = self.zoomed_window
            && self.windows.contains_key(&zoomed)
        {
            return SplitNode::Leaf(zoomed);
        }
        self.layout.clone()
    }

    pub fn register_buffer(&mut self, id: BufferId, view: Box<dyn PluginView>) {
        self.buffers.insert(id, view);
        self.touch_mru(id);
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

    /// Push a buffer on top of the active window's stack (Emacs `switch-to-buffer` / open-on-top flow).
    pub fn show_buffer_in_active(&mut self, buf_id: BufferId) -> bool {
        if !self.buffers.contains_key(&buf_id) {
            return false;
        }
        if let Some(win) = self.windows.get_mut(&self.active_window) {
            win.push_buffer(buf_id);
            self.touch_mru(buf_id);
            true
        } else {
            false
        }
    }

    pub fn pop_buffer_in_active(&mut self) -> bool {
        let Some(win) = self.windows.get_mut(&self.active_window) else {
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
        let Some(win) = self.windows.get_mut(&self.active_window) else {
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
        self.push_layout_history();
        self.zoomed_window = None;
        let new_win = self.alloc_window_id();
        self.windows.insert(new_win, WindowState::new(new_win, buf_id));
        self.layout.split_leaf(self.active_window, axis, new_win);
        self.active_window = new_win;
        self.touch_mru(buf_id);
        new_win
    }

    /// Close active window viewport ONLY (Emacs `delete-window`); buffers remain alive in `BufferStore`.
    pub fn close_active_window(&mut self) -> bool {
        if self.windows.len() <= 1 {
            return false;
        }
        self.push_layout_history();
        self.zoomed_window = None;
        let closing = self.active_window;
        if let Some(next_focus) = self.layout.remove_leaf(closing) {
            self.windows.remove(&closing);
            self.active_window = next_focus;
            if let Some(bid) = self.active_buffer_id() {
                self.touch_mru(bid);
            }
            true
        } else {
            false
        }
    }

    /// Kill a buffer (Emacs `kill-buffer`). Any windows displaying it pop back or fall back to another live buffer.
    pub fn kill_buffer(&mut self, target: BufferId) -> Result<(), String> {
        if self.buffers.len() <= 1 {
            return Err("Cannot kill the last remaining buffer".into());
        }
        if !self.buffers.contains_key(&target) {
            return Err("Buffer not found".into());
        }
        self.buffers.remove(&target);
        self.mru_buffers.retain(|b| *b != target);
        let fallback = self.mru_buffers[0];

        for win in self.windows.values_mut() {
            win.back_stack.retain(|b| *b != target);
            win.forward_stack.retain(|b| *b != target);
            if win.active_buffer == target && !win.pop_back(&self.buffers) {
                win.active_buffer = fallback;
            }
        }
        Ok(())
    }

    pub fn toggle_zoom(&mut self) -> bool {
        if self.zoomed_window == Some(self.active_window) {
            self.zoomed_window = None;
            false
        } else if self.windows.len() > 1 {
            self.zoomed_window = Some(self.active_window);
            true
        } else {
            false
        }
    }

    /// Emacs `winner-undo`: restore previous split layout.
    pub fn undo_layout(&mut self) -> bool {
        while let Some(prev) = self.layout_history.pop() {
            let mut leaves = Vec::new();
            prev.collect_leaves(&mut leaves);
            if leaves.iter().all(|w| self.windows.contains_key(w)) {
                self.layout = prev;
                self.zoomed_window = None;
                if !leaves.contains(&self.active_window) {
                    self.active_window = self.layout.first_leaf();
                }
                return true;
            }
        }
        false
    }

    pub fn focus_direction(&mut self, dx: i32, dy: i32) -> bool {
        self.zoomed_window = None;
        let mut rects = Vec::new();
        self.layout.collect_rects(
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
            .find(|(id, _)| *id == self.active_window)
            .copied()
        else {
            return false;
        };
        let cx = (cur.x + cur.w / 2) as i64;
        let cy = (cur.y + cur.h / 2) as i64;

        let mut best: Option<(i64, WindowId)> = None;
        for (id, r) in rects {
            if id == self.active_window {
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
            self.active_window = target;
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
        let mut windows: Vec<WindowState> = self.windows.values().cloned().collect();
        windows.sort_by_key(|w| w.id.0);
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
            layout: self.layout.clone(),
            active_window: self.active_window,
            windows,
            buffers,
            edit_scheme: edit_scheme.to_string(),
            theme_name: theme_name.to_string(),
        }
    }

    fn push_layout_history(&mut self) {
        self.layout_history.push(self.layout.clone());
        if self.layout_history.len() > 32 {
            self.layout_history.remove(0);
        }
    }
}
