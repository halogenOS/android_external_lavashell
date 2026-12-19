// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::blur::{BlurEdgeMode, BlurPyramidPlan};
use crate::geometry::{AffineTransform, PixelExtent, PixelRect};
use crate::scene::{CommandKind, DrawnArea, SceneCommands, SceneItem, SceneScope};
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadTarget {
    Frame,
    IsolatedLayer,
}

#[derive(Debug)]
pub(super) struct DestinationReadArea {
    area: PixelRect,
    reach: f64,
    target: ReadTarget,
}

impl DestinationReadArea {
    fn changed_after(
        &self,
        changed: PixelRect,
        extent: PixelExtent,
    ) -> Result<PixelRect, DrawError> {
        let reached = changed.grown_within(self.reach, extent)?;
        Ok((reached.intersect(self.area)).map_or(changed, |written| changed.union(written)))
    }

    fn needed_before(
        &self,
        needed: PixelRect,
        extent: PixelExtent,
    ) -> Result<PixelRect, DrawError> {
        match needed.intersect(self.area) {
            Some(written) => Ok(needed.union(written.grown_within(self.reach, extent)?)),
            None => Ok(needed),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RedrawnRegion {
    pub(super) damage: PixelRect,
    pub(super) painted: PixelRect,
}

pub(super) fn redrawn_region(
    commands: SceneCommands<'_>,
    requested: PixelRect,
    extent: PixelExtent,
    skip_scene_errors: bool,
    reads: &mut Vec<DestinationReadArea>,
    skipped: &mut Vec<DrawError>,
) -> Result<RedrawnRegion, DrawError> {
    reads.clear();
    let full = PixelRect::from_extent(extent);
    if skip_scene_errors && requested.covered_pixels() == full {
        return Ok(RedrawnRegion {
            damage: full,
            painted: full,
        });
    }
    let frame = ReadScope {
        transform: AffineTransform::IDENTITY,
        bounds: None,
        target: ReadTarget::Frame,
    };
    if commands.reads_destination() {
        let mut collector = ReadCollector {
            extent,
            reads,
            skipped,
            skip_scene_errors,
            fell_back_to_full: false,
        };
        collector.collect(commands, frame)?;
        if collector.fell_back_to_full {
            return Ok(RedrawnRegion {
                damage: full,
                painted: full,
            });
        }
    }
    let damage = (reads.iter())
        .try_fold(requested, |changed, read| {
            read.changed_after(changed, extent)
        })?
        .covered_pixels();
    let painted = (reads.iter().rev())
        .filter(|read| read.target == ReadTarget::Frame)
        .try_fold(damage, |needed, read| read.needed_before(needed, extent))?;
    Ok(RedrawnRegion { damage, painted })
}

#[derive(Clone, Copy)]
struct ReadScope {
    transform: AffineTransform,
    bounds: Option<PixelRect>,
    target: ReadTarget,
}

impl ReadScope {
    fn within(self, clip: DrawnArea) -> Option<Self> {
        let bounds = match (self.bounds, clip) {
            (_, DrawnArea::Nothing) => return None,
            (Some(outer), DrawnArea::Within(inner)) => Some(outer.intersect(inner)?),
            (None, DrawnArea::Within(inner)) => Some(inner),
            (outer, DrawnArea::Everywhere) => outer,
        };
        Some(Self { bounds, ..self })
    }

    fn read(
        self,
        drawn: DrawnArea,
        reach: f64,
        extent: PixelExtent,
    ) -> Option<DestinationReadArea> {
        let area = match drawn {
            DrawnArea::Nothing => None,
            DrawnArea::Within(area) => Some(area),
            DrawnArea::Everywhere => Some(PixelRect::from_extent(extent)),
        }?;
        let area = match self.bounds {
            Some(bounds) => area.intersect(bounds)?,
            None => area,
        };
        (reach > 0.0).then_some(DestinationReadArea {
            area,
            reach,
            target: self.target,
        })
    }
}

struct ReadCollector<'a> {
    extent: PixelExtent,
    reads: &'a mut Vec<DestinationReadArea>,
    skipped: &'a mut Vec<DrawError>,
    skip_scene_errors: bool,
    fell_back_to_full: bool,
}

impl ReadCollector<'_> {
    fn collect(&mut self, commands: SceneCommands<'_>, scope: ReadScope) -> Result<(), DrawError> {
        for item in commands.items() {
            if let Err(error) = self.collect_item(item, scope) {
                if self.skip_scene_errors && error.next_step() == NextStep::ChangeTheScene {
                    self.fell_back_to_full = true;
                    return Ok(());
                }
                return Err(error);
            }
            if self.fell_back_to_full {
                return Ok(());
            }
        }
        Ok(())
    }

    fn collect_item(&mut self, item: SceneItem<'_>, scope: ReadScope) -> Result<(), DrawError> {
        match item {
            SceneItem::Primitive(..) | SceneItem::BackdropBlur(..) => {
                if let Some(read) = item.destination_read() {
                    let reach = read.reach_within(self.extent, scope.transform)?;
                    let drawn = item.drawn_area(scope.transform)?;
                    self.reads.extend(scope.read(drawn, reach, self.extent));
                }
            }
            SceneItem::Retained(leaf) => {
                if leaf.needs_damage_walk(scope.transform) {
                    self.collect(leaf.commands(), scope)?;
                }
            }
            SceneItem::Scoped {
                scope: SceneScope::Discarded,
                ..
            } => {}
            SceneItem::Scoped {
                scope: SceneScope::Timed(..),
                commands,
            } => self.collect(commands, scope)?,
            SceneItem::Scoped {
                scope: SceneScope::Clip(clip),
                commands,
            } => {
                let clip = (clip.drawn_area(scope.transform))
                    .map_err(DrawError::lowering(CommandKind::Clip))?;
                if let Some(clipped) = scope.within(clip) {
                    self.collect(commands, clipped)?;
                }
            }
            SceneItem::Scoped {
                scope: SceneScope::Transform(inner),
                commands,
            } => {
                let transform = (scope.transform.concat(*inner))
                    .map_err(DrawError::lowering(CommandKind::Transform))?;
                self.collect(commands, ReadScope { transform, ..scope })?;
            }
            SceneItem::Scoped {
                scope: SceneScope::Group(group),
                commands,
            } => {
                let layer = ReadScope {
                    target: ReadTarget::IsolatedLayer,
                    ..scope
                };
                let children = if group.is_plain_fade() { scope } else { layer };
                self.collect(commands, children)?;
                if self.fell_back_to_full {
                    return Ok(());
                }
                if let Some(sigma) = group.blur {
                    let reach = (BlurPyramidPlan::plan(sigma, BlurEdgeMode::Decal, self.extent))
                        .map_err(DrawError::lowering(CommandKind::Group))?
                        .reach();
                    self.skipped.clear();
                    let drawn = group.drawn_area_collecting(
                        commands,
                        scope.transform,
                        self.skip_scene_errors.then_some(self.skipped),
                    )?;
                    self.reads.extend(layer.read(drawn, reach, self.extent));
                }
            }
        }
        Ok(())
    }
}
