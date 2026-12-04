use glyphst_sdk::{Axis, PaneId, PluginView, Uri};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Recursive binary split layout tree (Hyprland/Emacs window tree style).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SplitNode {
    Leaf(PaneId),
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
    pub fn split_leaf(&mut self, target: PaneId, axis: Axis, new_pane: PaneId) -> bool {
        match self {
            SplitNode::Leaf(id) if *id == target => {
                *self = SplitNode::Split {
                    axis: axis.into(),
                    ratio: 50,
                    first: Box::new(SplitNode::Leaf(target)),
                    second: Box::new(SplitNode::Leaf(new_pane)),
                };
                true
            }
            SplitNode::Leaf(_) => false,
            SplitNode::Split { first, second, .. } => {
                first.split_leaf(target, axis, new_pane)
                    || second.split_leaf(target, axis, new_pane)
            }
        }
    }

    pub fn remove_leaf(&mut self, target: PaneId) -> Option<PaneId> {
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

    pub fn first_leaf(&self) -> PaneId {
        match self {
            SplitNode::Leaf(id) => *id,
            SplitNode::Split { first, .. } => first.first_leaf(),
        }
    }

    pub fn collect_rects(&self, rect: NormalizedRect, out: &mut Vec<(PaneId, NormalizedRect)>) {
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

/// Serializable workspace snapshot prepared for Phase D XMonad-style `--resume` reload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub layout: SplitNode,
    pub active_pane: PaneId,
    pub panes: Vec<PaneSnapshot>,
    pub edit_scheme: String,
    pub theme_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaneSnapshot {
    pub id: PaneId,
    pub view_type: String,
    pub uri: Uri,
}

pub struct Workspace {
    pub layout: SplitNode,
    pub active_pane: PaneId,
    pub panes: HashMap<PaneId, Box<dyn PluginView>>,
    next_id: u64,
}

impl Workspace {
    pub fn new(initial_id: PaneId, initial_view: Box<dyn PluginView>) -> Self {
        let mut panes = HashMap::new();
        panes.insert(initial_id, initial_view);
        Self {
            layout: SplitNode::Leaf(initial_id),
            active_pane: initial_id,
            panes,
            next_id: initial_id.0 + 1,
        }
    }

    pub fn alloc_pane_id(&mut self) -> PaneId {
        let id = PaneId(self.next_id);
        self.next_id += 1;
        id
    }

    pub fn active_view(&self) -> Option<&dyn PluginView> {
        self.panes.get(&self.active_pane).map(|v| v.as_ref())
    }

    pub fn active_view_mut(&mut self) -> Option<&mut Box<dyn PluginView>> {
        self.panes.get_mut(&self.active_pane)
    }

    pub fn split_active(&mut self, axis: Axis, new_id: PaneId, view: Box<dyn PluginView>) {
        self.panes.insert(new_id, view);
        self.layout.split_leaf(self.active_pane, axis, new_id);
        self.active_pane = new_id;
    }

    pub fn close_active(&mut self) -> bool {
        if self.panes.len() <= 1 {
            return false;
        }
        let closing = self.active_pane;
        if let Some(next_focus) = self.layout.remove_leaf(closing) {
            self.panes.remove(&closing);
            self.active_pane = next_focus;
            true
        } else {
            false
        }
    }

    /// Spatial pane focus switching (`Alt+h/j/k/l`) using layout geometry.
    pub fn focus_direction(&mut self, dx: i32, dy: i32) -> bool {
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
        let Some((_, cur)) = rects.iter().find(|(id, _)| *id == self.active_pane).copied() else {
            return false;
        };
        let cx = (cur.x + cur.w / 2) as i64;
        let cy = (cur.y + cur.h / 2) as i64;

        let mut best: Option<(i64, PaneId)> = None;
        for (id, r) in rects {
            if id == self.active_pane {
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
            self.active_pane = target;
            true
        } else {
            false
        }
    }

    pub fn snapshot(&self, edit_scheme: &str, theme_name: &str) -> SessionSnapshot {
        let mut panes: Vec<PaneSnapshot> = self
            .panes
            .iter()
            .map(|(id, v)| PaneSnapshot {
                id: *id,
                view_type: v.view_type().to_string(),
                uri: v.uri(),
            })
            .collect();
        panes.sort_by_key(|p| p.id.0);
        SessionSnapshot {
            layout: self.layout.clone(),
            active_pane: self.active_pane,
            panes,
            edit_scheme: edit_scheme.to_string(),
            theme_name: theme_name.to_string(),
        }
    }
}
