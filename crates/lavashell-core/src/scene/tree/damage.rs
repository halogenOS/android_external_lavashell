// SPDX-License-Identifier: GPL-3.0-only
use super::order::{StoredGraft, StoredGroup, StoredLeaf, StoredVisitor};
use super::slot::GroupValuesRef;
use super::{
    ContentGeneration, EdgeStretch, GroupValues, NamespaceId, NodeKey, Presented, Rect, VisibleArea,
};
use crate::geometry::Viewport;
use crate::retained::Extent;
use crate::scene::Affine;
use crate::units::Dp;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ops::Deref;

#[derive(Default)]
pub struct DamageTracker {
    viewport: Option<Viewport>,
    records: HashMap<NodeKey, Record>,
    presentation: u64,
    carried: Option<Rect>,
}

struct Record {
    placed: u64,
    painted: PaintedNode,
    presentation: u64,
}

enum PaintedNode {
    Group {
        values: GroupValues,
        output: Option<Rect>,
    },
    Graft(NamespaceId),
    Leaf {
        generation: ContentGeneration,
        output: Option<Rect>,
    },
}

enum PaintedView<'a> {
    Group {
        values: GroupValuesRef<'a>,
        output: Option<Rect>,
    },
    Graft(NamespaceId),
    Leaf {
        generation: &'a ContentGeneration,
        output: Option<Rect>,
    },
}

impl PaintedView<'_> {
    fn output(&self) -> Option<Rect> {
        match *self {
            Self::Group { output, .. } | Self::Leaf { output, .. } => output,
            Self::Graft(_) => None,
        }
    }

    fn matches(&self, stored: &PaintedNode) -> bool {
        match (self, stored) {
            (
                Self::Leaf { generation, output },
                PaintedNode::Leaf {
                    generation: stored_generation,
                    output: stored_output,
                },
            ) => *generation == stored_generation && *output == *stored_output,
            (
                Self::Group { values, output },
                PaintedNode::Group {
                    values: stored_values,
                    output: stored_output,
                },
            ) => *values == *stored_values && *output == *stored_output,
            (Self::Graft(namespace), PaintedNode::Graft(stored_namespace)) => {
                *namespace == *stored_namespace
            }
            (Self::Group { .. }, PaintedNode::Graft(_) | PaintedNode::Leaf { .. })
            | (Self::Graft(_), PaintedNode::Group { .. } | PaintedNode::Leaf { .. })
            | (Self::Leaf { .. }, PaintedNode::Group { .. } | PaintedNode::Graft(_)) => false,
        }
    }

    fn into_owned(self) -> PaintedNode {
        match self {
            Self::Group { values, output } => PaintedNode::Group {
                values: values.to_owned(),
                output,
            },
            Self::Graft(namespace) => PaintedNode::Graft(namespace),
            Self::Leaf { generation, output } => PaintedNode::Leaf {
                generation: generation.clone(),
                output,
            },
        }
    }
}

#[derive(Clone, Copy)]
struct Enclosing {
    changed: bool,
    area: VisibleArea,
    stretch_depth: usize,
}

#[derive(Clone, Copy)]
struct ActiveStretch {
    stretch: EdgeStretch,
    world: Affine,
    world_inverse: Affine,
}

struct Pass<'a> {
    records: &'a mut HashMap<NodeKey, Record>,
    presentation: u64,
    visited_existing: usize,
    pixel: Dp,
    scope: Enclosing,
    stretches: Vec<ActiveStretch>,
    damage: Option<Rect>,
}

impl DamageTracker {
    pub fn invalidate(&mut self) {
        self.viewport = None;
        self.records.clear();
        self.presentation = 0;
        self.carried = None;
    }

    pub fn carry(&mut self, unpresented: Rect) {
        add(&mut self.carried, unpresented);
    }

    pub fn damage(&mut self, scene: Presented<'_>, viewport: Viewport) -> Option<Rect> {
        self.presentation += 1;
        let presentation = self.presentation;
        let previous_len = self.records.len();
        let area = Rect::from_size(viewport.size);
        let initial_damage = if self.viewport == Some(viewport) {
            self.carried.take()
        } else {
            self.carried = None;
            Some(area)
        };
        let mut pass = Pass {
            records: &mut self.records,
            presentation,
            visited_existing: 0,
            pixel: viewport.pixel(),
            scope: Enclosing {
                changed: false,
                area: VisibleArea::new(area),
                stretch_depth: 0,
            },
            stretches: Vec::new(),
            damage: initial_damage,
        };
        scene.paint_order().walk_stored(&mut pass);
        let Pass {
            mut damage,
            visited_existing,
            ..
        } = pass;
        if visited_existing < previous_len {
            self.records.retain(|_, record| {
                if record.presentation != presentation {
                    record
                        .output()
                        .into_iter()
                        .for_each(|gone| add(&mut damage, gone));
                }
                record.presentation == presentation
            });
        }
        self.viewport = Some(viewport);
        damage.and_then(|r| whole(r, area))
    }
}

impl Pass<'_> {
    fn record_node(
        &mut self,
        key: NodeKey,
        placed: u64,
        painted: PaintedView<'_>,
        propagated: Option<&mut bool>,
    ) {
        let changed = match self.records.entry(key) {
            Entry::Occupied(mut existing) => {
                let record = existing.get_mut();
                if record.presentation != self.presentation {
                    self.visited_existing += 1;
                    record.presentation = self.presentation;
                }
                let changed = self.scope.changed
                    || record.placed != placed
                    || !painted.matches(&record.painted);
                if changed {
                    let shown = record.output();
                    let output = painted.output();
                    record.placed = placed;
                    record.painted = painted.into_owned();
                    (shown.into_iter())
                        .chain(output)
                        .for_each(|r| add(&mut self.damage, r));
                }
                changed
            }
            Entry::Vacant(vacant) => {
                let record = vacant.insert(Record {
                    placed,
                    painted: painted.into_owned(),
                    presentation: self.presentation,
                });
                if let Some(output) = record.output() {
                    add(&mut self.damage, output);
                }
                true
            }
        };
        if let Some(slot) = propagated {
            *slot = changed;
        }
    }

    fn map_through_stretches(&self, rect: Rect) -> Rect {
        self.stretches.iter().rev().fold(rect, |current, active| {
            let local = active.world_inverse.map_rect(current);
            let warped = active.stretch.map_content_rect_to_screen(local);
            if warped == local {
                current
            } else {
                active.world.map_rect(warped)
            }
        })
    }

    fn visit_branch(
        &mut self,
        key: NodeKey,
        placed: u64,
        painted: PaintedView<'_>,
        enclosed: Enclosing,
    ) -> Enclosing {
        let mut inside = enclosed;
        self.record_node(key, placed, painted, Some(&mut inside.changed));
        std::mem::replace(&mut self.scope, inside)
    }
}

impl<'p> StoredVisitor<'p> for Pass<'_> {
    type Saved = Enclosing;

    fn group(&mut self, group: StoredGroup<'p>) -> Enclosing {
        let clipped = self.scope.area.clip(group.values.clip, group.world);
        let scope = group.values.scope.map(Deref::deref);
        let scope_output =
            scope.and_then(|scope| clipped.filtered_output(scope, group.world, self.pixel));
        let active_stretch = group.values.stretch.filter(EdgeStretch::is_active);
        let stretch_output = active_stretch.and_then(|stretch| {
            clipped.show_extent(Extent::from(stretch.bounds), group.world, self.pixel)
        });
        let output = match (scope_output, stretch_output) {
            (Some(a), Some(b)) => Some(a.union(b)),
            (Some(rect), None) | (None, Some(rect)) => Some(rect),
            (None, None) => None,
        }
        .map(|rect| self.map_through_stretches(rect));
        if let Some(stretch) = active_stretch
            && let Some(world_inverse) = group.world.inverse()
        {
            self.stretches.push(ActiveStretch {
                stretch,
                world: group.world,
                world_inverse,
            });
        }
        let enclosed = Enclosing {
            changed: self.scope.changed,
            area: clipped.scope(scope, group.world),
            stretch_depth: self.stretches.len(),
        };
        let painted = PaintedView::Group {
            values: group.values,
            output,
        };
        self.visit_branch(group.key, group.placed, painted, enclosed)
    }

    fn graft(&mut self, graft: StoredGraft) -> Enclosing {
        let painted = PaintedView::Graft(graft.namespace);
        self.visit_branch(graft.key, graft.placed, painted, self.scope)
    }

    fn leaf(&mut self, leaf: StoredLeaf<'p>) {
        let output = leaf
            .leaf
            .content
            .painted_extent()
            .and_then(|extent| {
                self.scope
                    .area
                    .show_extent(extent, leaf.leaf.world, self.pixel)
            })
            .map(|rect| self.map_through_stretches(rect));
        let painted = PaintedView::Leaf {
            generation: leaf.leaf.content.generation(),
            output,
        };
        self.record_node(leaf.leaf.key, leaf.placed, painted, None);
    }

    fn exit(&mut self, saved: Enclosing) {
        self.stretches.truncate(saved.stretch_depth);
        self.scope = saved;
    }
}

impl PaintedNode {
    fn output(&self) -> Option<Rect> {
        match *self {
            Self::Group { output, .. } | Self::Leaf { output, .. } => output,
            Self::Graft(_) => None,
        }
    }
}

impl Record {
    fn output(&self) -> Option<Rect> {
        self.painted.output()
    }
}

fn add(damage: &mut Option<Rect>, r: Rect) {
    *damage = Some(damage.map_or(r, |old| old.union(r)));
}

fn whole(damage: Rect, viewport: Rect) -> Option<Rect> {
    let (x, y) = (damage.x.floor(), damage.y.floor());
    let right = (damage.x + damage.width).ceil();
    let bottom = (damage.y + damage.height).ceil();
    Rect::new(x, y, right - x, bottom - y).intersection(viewport)
}
