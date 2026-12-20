// SPDX-License-Identifier: GPL-3.0-only
use super::{
    GroupScope, GroupValues, NamespaceId, NodeKey, PaintVisitor, PlacedGroup, PlacedLeaf, Presented,
};
use crate::effects::BlendMode;
use crate::scene::{Affine, DrawCommand};

pub(crate) struct Restores(usize);

impl Restores {
    const NONE: Self = Self(0);

    pub(crate) fn close(self, out: &mut Vec<DrawCommand>) {
        out.extend(std::iter::repeat_n(DrawCommand::Restore, self.0));
    }
}

impl GroupValues {
    pub(crate) fn open(&self, out: &mut Vec<DrawCommand>) -> Restores {
        let Self {
            transform,
            opacity: _read_through_its_fade,
            clip,
            scope,
            stretch: _applied_by_renderer_group,
        } = self;
        out.push(DrawCommand::Save);
        if *transform != Affine::IDENTITY {
            out.push(DrawCommand::Transform(*transform));
        }
        if let Some(clip) = clip {
            out.push(DrawCommand::Clip {
                rect: clip.rect,
                corners: clip.corners.into(),
            });
        }
        let faded = self.fade().map_or(Restores::NONE, |opacity| {
            out.push(DrawCommand::Opacity(opacity));
            Restores(1)
        });
        let scoped = scope
            .as_ref()
            .map_or(Restores::NONE, |scope| scope.open(out));
        Restores(1 + faded.0 + scoped.0)
    }
}

impl GroupScope {
    fn open(&self, out: &mut Vec<DrawCommand>) -> Restores {
        match self {
            Self::Clip { rect, corners } => {
                out.push(DrawCommand::Clip {
                    rect: *rect,
                    corners: *corners,
                });
                Restores::NONE
            }
            Self::Effect {
                bounds,
                blur,
                filter,
            } => {
                out.push(DrawCommand::EffectLayer {
                    bounds: *bounds,
                    blend: BlendMode::SourceOver,
                    blur: *blur,
                    filter: filter.clone(),
                });
                Restores(1)
            }
        }
    }
}

impl Presented<'_> {
    #[must_use]
    pub fn commands(self) -> Vec<DrawCommand> {
        let mut flattened = Flattened(Vec::new());
        self.paint_order().walk(&mut flattened);
        flattened.0
    }
}

struct Flattened(Vec<DrawCommand>);

impl PaintVisitor<'_> for Flattened {
    type Saved = Restores;

    fn group(&mut self, group: PlacedGroup) -> Restores {
        group.values.open(&mut self.0)
    }

    fn graft(&mut self, _: NodeKey, _: NamespaceId) -> Restores {
        Restores::NONE
    }

    fn leaf(&mut self, leaf: PlacedLeaf<'_>) {
        self.0.extend(leaf.content.commands().iter().cloned());
    }

    fn exit(&mut self, restores: Restores) {
        restores.close(&mut self.0);
    }
}
