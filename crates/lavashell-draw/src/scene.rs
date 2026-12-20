// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::blend::BlendMode;
use crate::blur::{BlurEdgeMode, BlurPyramidPlan};
use crate::clip::Clip;
use crate::color::{WorkingColor, WorkingPixel};
use crate::field::{FieldArea, UnionField};
use crate::geometry::{AffineTransform, PixelExtent, PixelRect, RoundedRect};
use crate::glyph::GlyphRun;
use crate::image_brush::ImageBrush;
use crate::paint::Paint;
use crate::path::{FillRule, PathData};
use crate::placement::Placement;
use crate::program::{LayerProgramCall, LayerSampling, ProgramRead, RegionProgramCall};
use crate::scalar::{NonNegativeScalar, PositiveScalar, UnitInterval};
use crate::shadow::{RoundedShadow, SHADOW_REACH_SIGMAS};
use crate::stroke::Stroke;
use crate::timing::TimingLabel;
use lavashell_enum_values::enum_with_values;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use lavashell_ids::UniqueId;
use std::ops::ControlFlow;
use std::sync::Arc;

mod flags;

pub(crate) use flags::DestinationRead;
use flags::LeafFlags;

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum CommandKind {
        FillRoundedRect,
        FillBand,
        FillField,
        FillPath,
        StrokePath,
        RoundedShadow,
        DrawImage,
        DrawGlyphs,
        RunProgram,
        BackdropBlur,
        Clip,
        Transform,
        Group,
        Timed,
        Discarded,
    }

    pub const ALL;
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LeafId(UniqueId);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ResidentLeafId(UniqueId);

#[derive(Clone, Debug, PartialEq)]
pub enum PrimitiveCommand {
    FillRoundedRect {
        shape: RoundedRect,
        paint: Paint,
    },
    FillBand {
        outer: RoundedRect,
        inner: RoundedRect,
        paint: Paint,
    },
    FillField {
        field: Arc<UnionField>,
        area: FieldArea,
        paint: Paint,
    },
    FillPath {
        path: Arc<PathData>,
        rule: FillRule,
        paint: Paint,
    },
    StrokePath {
        path: Arc<PathData>,
        stroke: Stroke,
        paint: Paint,
    },
    RoundedShadow(RoundedShadow),
    DrawImage(Arc<ImageBrush>),
    DrawGlyphs {
        run: Arc<GlyphRun>,
        paint: Paint,
    },
    RunProgram {
        region: RoundedRect,
        call: RegionProgramCall,
    },
}

impl PrimitiveCommand {
    #[must_use]
    pub const fn kind(&self) -> CommandKind {
        match self {
            Self::FillRoundedRect { .. } => CommandKind::FillRoundedRect,
            Self::FillBand { .. } => CommandKind::FillBand,
            Self::FillField { .. } => CommandKind::FillField,
            Self::FillPath { .. } => CommandKind::FillPath,
            Self::StrokePath { .. } => CommandKind::StrokePath,
            Self::RoundedShadow(_) => CommandKind::RoundedShadow,
            Self::DrawImage(_) => CommandKind::DrawImage,
            Self::DrawGlyphs { .. } => CommandKind::DrawGlyphs,
            Self::RunProgram { .. } => CommandKind::RunProgram,
        }
    }

    fn drawn_area(&self, transform: AffineTransform) -> Result<PixelRect, DrawError> {
        match self {
            Self::FillRoundedRect { shape, .. } => transform.transform_rect_bounds(shape.rect),
            Self::FillBand { outer, .. } => transform.transform_rect_bounds(outer.rect),
            Self::FillField { field, area, .. } => transform.transform_rect_bounds(
                field
                    .extent()
                    .grown(NonNegativeScalar::new(area.outermost_level().max(0.0))?)?,
            ),
            Self::FillPath { path, .. } => path.bounds_under(transform),
            Self::StrokePath { path, stroke, .. } => transform.transform_rect_bounds(
                path.bounds_under(AffineTransform::IDENTITY)?
                    .grown(NonNegativeScalar::new(stroke.reach())?)?,
            ),
            Self::RoundedShadow(shadow) => {
                transform.transform_rect_bounds(shadow.caster.rect.grown(
                    NonNegativeScalar::new(shadow.sigma.get() * SHADOW_REACH_SIGMAS)?,
                )?)
            }
            Self::DrawImage(brush) => transform.transform_rect_bounds(brush.destination),
            Self::DrawGlyphs { run, .. } => transform.transform_rect_bounds(run.bounds()),
            Self::RunProgram { region, .. } => transform.transform_rect_bounds(region.rect),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub opacity: UnitInterval,
    pub blend: BlendMode,
    pub blur: Option<PositiveScalar>,
    pub program: Option<LayerProgramCall>,
}

impl Group {
    #[must_use]
    pub const fn with_opacity(opacity: UnitInterval) -> Self {
        Self {
            opacity,
            blend: BlendMode::SrcOver,
            blur: None,
            program: None,
        }
    }

    fn leaves_destination_unchanged(&self) -> bool {
        self.opacity == UnitInterval::ZERO
            && !self.blend.changes_destination_under_transparent_source()
    }

    pub(crate) fn is_plain_fade(&self) -> bool {
        self.blend == BlendMode::SrcOver && self.blur.is_none() && self.program.is_none()
    }

    pub(crate) fn layer(&self, children: SceneCommands<'_>) -> GroupLayer {
        let read_through_plain_fades = children
            .visit_destination_reads(AffineTransform::IDENTITY, &mut |_read, _transform| {
                ControlFlow::Break(None::<DrawError>)
            })
            .is_break();
        if self.is_plain_fade() && read_through_plain_fades {
            GroupLayer::StartsFromBelow
        } else {
            GroupLayer::Isolated
        }
    }

    pub(crate) fn drawn_area_collecting(
        &self,
        children: SceneCommands<'_>,
        transform: AffineTransform,
        skipped: Option<&mut Vec<DrawError>>,
    ) -> Result<DrawnArea, DrawError> {
        if self.blend.changes_destination_under_transparent_source() {
            return Ok(DrawnArea::Everywhere);
        }
        let children = children.drawn_area_collecting(transform, skipped)?;
        if self
            .program
            .as_ref()
            .is_some_and(|program| program.sampling() == LayerSampling::WholeLayer)
            && children != DrawnArea::Nothing
        {
            return Ok(DrawnArea::Everywhere);
        }
        match self.blur {
            Some(sigma) => children.grown(NonNegativeScalar::new(
                BlurPyramidPlan::largest_reach(sigma)
                    .map_err(DrawError::lowering(CommandKind::Group))?,
            )?),
            None => Ok(children),
        }
    }
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum GroupLayer {
        Isolated,
        StartsFromBelow,
    }

    pub const ALL;
}

impl GroupLayer {
    #[must_use]
    pub fn composite(
        self,
        blend: BlendMode,
        opacity: UnitInterval,
        layer: WorkingPixel,
        below: WorkingPixel,
    ) -> WorkingPixel {
        match self {
            Self::Isolated => blend.apply_full(layer * opacity.get(), below),
            Self::StartsFromBelow => below.lerp(layer, opacity.get()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackdropBlur {
    pub region: RoundedRect,
    pub sigma: PositiveScalar,
    pub edge_mode: BlurEdgeMode,
    pub tint: Option<WorkingColor>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SceneScope {
    Clip(Clip),
    Transform(AffineTransform),
    Group(Group),
    Timed(TimingLabel),
    Discarded,
}

impl SceneScope {
    #[must_use]
    pub const fn kind(&self) -> CommandKind {
        match self {
            Self::Clip(_) => CommandKind::Clip,
            Self::Transform(_) => CommandKind::Transform,
            Self::Group(_) => CommandKind::Group,
            Self::Timed(_) => CommandKind::Timed,
            Self::Discarded => CommandKind::Discarded,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum SceneEntry {
    Primitive(PrimitiveCommand),
    BackdropBlur(BackdropBlur),
    Scope { scope: SceneScope, entries: usize },
    Retained(RetainedLeaf),
}

#[derive(Clone, Copy, Debug)]
pub enum SceneItem<'scene> {
    Primitive(&'scene PrimitiveCommand),
    BackdropBlur(&'scene BackdropBlur),
    Scoped {
        scope: &'scene SceneScope,
        commands: SceneCommands<'scene>,
    },
    Retained(&'scene RetainedLeaf),
}

#[derive(Clone, Copy, Debug)]
pub struct SceneCommands<'scene> {
    entries: &'scene [SceneEntry],
}

impl<'scene> SceneCommands<'scene> {
    #[must_use]
    pub fn items(self) -> SceneItems<'scene> {
        SceneItems {
            remaining: self.entries,
        }
    }

    pub(crate) fn drawn_area(self, transform: AffineTransform) -> Result<DrawnArea, DrawError> {
        self.drawn_area_collecting(transform, None)
    }

    pub(crate) fn drawn_area_collecting(
        self,
        transform: AffineTransform,
        mut skipped: Option<&mut Vec<DrawError>>,
    ) -> Result<DrawnArea, DrawError> {
        let mut area = DrawnArea::Nothing;
        for item in self.items() {
            match item.drawn_area_collecting(transform, skipped.as_deref_mut()) {
                Ok(item_area) => area = area.union(item_area),
                Err(error)
                    if error.next_step() == NextStep::ChangeTheScene
                        && let Some(errors) = skipped.as_deref_mut() =>
                {
                    errors.push(error);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(area)
    }
}

pub struct SceneItems<'scene> {
    remaining: &'scene [SceneEntry],
}

impl<'scene> Iterator for SceneItems<'scene> {
    type Item = SceneItem<'scene>;

    fn next(&mut self) -> Option<SceneItem<'scene>> {
        let (first, rest) = self.remaining.split_first()?;
        self.remaining = rest;
        Some(match first {
            SceneEntry::Primitive(primitive) => SceneItem::Primitive(primitive),
            SceneEntry::BackdropBlur(blur) => SceneItem::BackdropBlur(blur),
            SceneEntry::Retained(leaf) => SceneItem::Retained(leaf),
            SceneEntry::Scope { scope, entries } => {
                let (inside, after) = rest.split_at(*entries);
                self.remaining = after;
                SceneItem::Scoped {
                    scope,
                    commands: SceneCommands { entries: inside },
                }
            }
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DrawnArea {
    Nothing,
    Within(PixelRect),
    Everywhere,
}

impl DrawnArea {
    fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::Everywhere, _) | (_, Self::Everywhere) => Self::Everywhere,
            (Self::Nothing, area) | (area, Self::Nothing) => area,
            (Self::Within(first), Self::Within(second)) => Self::Within(first.union(second)),
        }
    }

    fn within(self, clip: PixelRect) -> Self {
        match self {
            Self::Nothing => Self::Nothing,
            Self::Everywhere => Self::Within(clip),
            Self::Within(area) => area.intersect(clip).map_or(Self::Nothing, Self::Within),
        }
    }

    fn inside(self, clip: Self) -> Self {
        match clip {
            Self::Nothing => Self::Nothing,
            Self::Within(bounds) => self.within(bounds),
            Self::Everywhere => self,
        }
    }

    fn grown(self, margin: NonNegativeScalar) -> Result<Self, DrawError> {
        Ok(match self {
            Self::Within(area) => Self::Within(area.grown(margin)?),
            Self::Nothing | Self::Everywhere => self,
        })
    }

    pub(crate) fn placed(self, transform: AffineTransform) -> Result<Self, DrawError> {
        Ok(match self {
            Self::Within(area) => Self::Within(transform.transform_rect_bounds(area)?),
            Self::Nothing | Self::Everywhere => self,
        })
    }

    pub(crate) fn placed_by(self, placement: Placement) -> Self {
        match self {
            Self::Within(area) => Self::Within(placement.device_rect(area)),
            Self::Nothing | Self::Everywhere => self,
        }
    }

    #[must_use]
    pub fn meets(self, scissor: PixelRect) -> bool {
        match self {
            Self::Nothing => false,
            Self::Within(area) => area.overlaps(scissor),
            Self::Everywhere => true,
        }
    }
}

impl SceneItem<'_> {
    pub(crate) fn destination_read(self) -> Option<DestinationRead> {
        match self {
            SceneItem::BackdropBlur(blur) => Some(DestinationRead::Backdrop(*blur)),
            SceneItem::Primitive(PrimitiveCommand::RunProgram { call, .. }) => match call.read() {
                ProgramRead::Destination(reads) => Some(DestinationRead::Program(reads)),
                ProgramRead::Coverage => None,
            },
            SceneItem::Primitive(_) | SceneItem::Scoped { .. } | SceneItem::Retained(_) => None,
        }
    }

    pub(crate) fn drawn_area(self, transform: AffineTransform) -> Result<DrawnArea, DrawError> {
        self.drawn_area_collecting(transform, None)
    }

    pub(crate) fn drawn_area_collecting(
        self,
        transform: AffineTransform,
        skipped: Option<&mut Vec<DrawError>>,
    ) -> Result<DrawnArea, DrawError> {
        let area = match self {
            SceneItem::Primitive(primitive) => DrawnArea::Within(
                primitive
                    .drawn_area(transform)
                    .map_err(DrawError::lowering(primitive.kind()))?,
            ),
            SceneItem::BackdropBlur(blur) => DrawnArea::Within(
                transform
                    .transform_rect_bounds(blur.region.rect)
                    .map_err(DrawError::lowering(CommandKind::BackdropBlur))?,
            ),
            SceneItem::Retained(leaf) => {
                leaf.commands().drawn_area_collecting(transform, skipped)?
            }
            SceneItem::Scoped { scope, commands } => match scope {
                SceneScope::Clip(clip) => {
                    let clip = (clip.drawn_area(transform))
                        .map_err(DrawError::lowering(CommandKind::Clip))?;
                    let area = commands.drawn_area_collecting(transform, skipped)?;
                    area.inside(clip)
                }
                SceneScope::Transform(inner) => commands.drawn_area_collecting(
                    transform
                        .concat(*inner)
                        .map_err(DrawError::lowering(CommandKind::Transform))?,
                    skipped,
                )?,
                SceneScope::Group(group) => {
                    group.drawn_area_collecting(commands, transform, skipped)?
                }
                SceneScope::Timed(..) => commands.drawn_area_collecting(transform, skipped)?,
                SceneScope::Discarded => DrawnArea::Nothing,
            },
        };
        Ok(area)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RetainedLeaf {
    id: LeafId,
    resident_id: ResidentLeafId,
    drawn_area: DrawnArea,
    flags: LeafFlags,
    entries: Arc<Vec<SceneEntry>>,
}

impl RetainedLeaf {
    pub fn record(build: impl FnOnce(&mut LeafDraft)) -> Result<Self, DrawError> {
        Self::record_with_resident_id(ResidentLeafId(UniqueId::new()), build)
    }

    pub fn record_with_resident_id(
        resident_id: ResidentLeafId,
        build: impl FnOnce(&mut LeafDraft),
    ) -> Result<Self, DrawError> {
        let mut draft = LeafDraft::default();
        build(&mut draft);
        let commands = SceneCommands {
            entries: &draft.entries,
        };
        let drawn_area = commands.drawn_area(AffineTransform::IDENTITY)?;
        let flags = LeafFlags::of(commands);
        Ok(Self {
            id: LeafId(UniqueId::new()),
            resident_id,
            drawn_area,
            flags,
            entries: Arc::new(draft.entries),
        })
    }

    #[must_use]
    pub const fn id(&self) -> &LeafId {
        &self.id
    }

    #[must_use]
    pub const fn resident_id(&self) -> &ResidentLeafId {
        &self.resident_id
    }

    #[must_use]
    pub const fn drawn_area(&self) -> DrawnArea {
        self.drawn_area
    }

    #[must_use]
    pub fn commands(&self) -> SceneCommands<'_> {
        SceneCommands {
            entries: &self.entries,
        }
    }
}

#[derive(Debug, Default)]
pub struct LeafDraft {
    entries: Vec<SceneEntry>,
}

impl LeafDraft {
    pub fn fill_rounded_rect(&mut self, shape: RoundedRect, paint: Paint) {
        self.push_primitive(PrimitiveCommand::FillRoundedRect { shape, paint });
    }

    pub fn fill_band(&mut self, outer: RoundedRect, inner: RoundedRect, paint: Paint) {
        self.push_primitive(PrimitiveCommand::FillBand {
            outer,
            inner,
            paint,
        });
    }

    pub fn fill_field(&mut self, field: Arc<UnionField>, area: FieldArea, paint: Paint) {
        self.push_primitive(PrimitiveCommand::FillField { field, area, paint });
    }

    pub fn fill_path(&mut self, path: Arc<PathData>, rule: FillRule, paint: Paint) {
        self.push_primitive(PrimitiveCommand::FillPath { path, rule, paint });
    }

    pub fn stroke_path(&mut self, path: Arc<PathData>, stroke: Stroke, paint: Paint) {
        self.push_primitive(PrimitiveCommand::StrokePath {
            path,
            stroke,
            paint,
        });
    }

    pub fn rounded_shadow(&mut self, shadow: RoundedShadow) {
        self.push_primitive(PrimitiveCommand::RoundedShadow(shadow));
    }

    pub fn draw_image(&mut self, image: ImageBrush) {
        self.push_primitive(PrimitiveCommand::DrawImage(Arc::new(image)));
    }

    pub fn draw_glyphs(&mut self, run: Arc<GlyphRun>, paint: Paint) {
        self.push_primitive(PrimitiveCommand::DrawGlyphs { run, paint });
    }

    pub fn run_program(&mut self, region: RoundedRect, call: impl Into<RegionProgramCall>) {
        self.push_primitive(PrimitiveCommand::RunProgram {
            region,
            call: call.into(),
        });
    }

    pub fn backdrop_blur(&mut self, blur: BackdropBlur) {
        self.entries.push(SceneEntry::BackdropBlur(blur));
    }

    pub fn clipped(&mut self, clip: impl Into<Clip>, build: impl FnOnce(&mut Self)) {
        self.push_scope(SceneScope::Clip(clip.into()), build);
    }

    pub fn transformed(&mut self, transform: AffineTransform, build: impl FnOnce(&mut Self)) {
        self.push_scope(SceneScope::Transform(transform), build);
    }

    pub fn grouped(&mut self, group: Group, build: impl FnOnce(&mut Self)) {
        if group.leaves_destination_unchanged() {
            let start = self.entries.len();
            build(self);
            self.entries.truncate(start);
        } else {
            self.push_scope(SceneScope::Group(group), build);
        }
    }

    pub fn timed(&mut self, label: TimingLabel, build: impl FnOnce(&mut Self)) {
        self.push_scope(SceneScope::Timed(label), build);
    }

    pub fn discarded(&mut self, build: impl FnOnce(&mut Self)) {
        self.push_scope(SceneScope::Discarded, build);
    }

    pub fn place_retained(&mut self, leaf: &RetainedLeaf) {
        self.entries.push(SceneEntry::Retained(leaf.clone()));
    }

    fn push_primitive(&mut self, primitive: PrimitiveCommand) {
        self.entries.push(SceneEntry::Primitive(primitive));
    }

    fn push_scope(&mut self, scope: SceneScope, build: impl FnOnce(&mut Self)) {
        let start = self.entries.len();
        self.entries.push(SceneEntry::Scope { scope, entries: 0 });
        build(self);
        let inside = self.entries.len() - start - 1;
        if inside == 0 {
            self.entries.truncate(start);
        } else if let Some(SceneEntry::Scope { entries, .. }) = self.entries.get_mut(start) {
            *entries = inside;
        }
    }
}

#[derive(Debug, Default)]
pub struct FrameSession {
    entries: Vec<SceneEntry>,
}

#[derive(Clone, Copy, Debug)]
enum Damage {
    Whole,
    Within(PixelRect),
    Nothing,
}

impl FrameSession {
    pub fn begin(&mut self, extent: PixelExtent) -> FrameDraft<'_> {
        self.entries.clear();
        FrameDraft {
            extent,
            clear_color: WorkingColor::TRANSPARENT,
            damage: Damage::Whole,
            whole_frame_label: None,
            entries: &mut self.entries,
        }
    }
}

#[derive(Debug)]
pub struct FrameDraft<'session> {
    extent: PixelExtent,
    clear_color: WorkingColor,
    damage: Damage,
    whole_frame_label: Option<TimingLabel>,
    entries: &'session mut Vec<SceneEntry>,
}

impl<'session> FrameDraft<'session> {
    pub fn clear(&mut self, color: WorkingColor) {
        self.clear_color = color;
    }

    pub fn set_damage(&mut self, rect: PixelRect) {
        self.damage = Damage::Within(rect);
    }

    pub fn set_nothing_damaged(&mut self) {
        self.damage = Damage::Nothing;
    }

    pub fn time_whole_frame(&mut self, label: TimingLabel) {
        self.whole_frame_label = Some(label);
    }

    pub fn draw(&mut self, build: impl FnOnce(&mut LeafDraft)) {
        let mut leaf = LeafDraft {
            entries: std::mem::take(self.entries),
        };
        build(&mut leaf);
        *self.entries = leaf.entries;
    }

    #[must_use]
    pub fn finish_borrowed(self) -> FrameSceneRef<'session> {
        FrameSceneRef {
            extent: self.extent,
            clear_color: self.clear_color,
            damage: self.damage,
            whole_frame_label: self.whole_frame_label,
            commands: SceneCommands {
                entries: self.entries,
            },
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FrameSceneRef<'session> {
    extent: PixelExtent,
    clear_color: WorkingColor,
    damage: Damage,
    whole_frame_label: Option<TimingLabel>,
    commands: SceneCommands<'session>,
}

impl<'session> FrameSceneRef<'session> {
    #[must_use]
    pub const fn extent(&self) -> PixelExtent {
        self.extent
    }

    #[must_use]
    pub const fn clear_color(&self) -> WorkingColor {
        self.clear_color
    }

    #[must_use]
    pub fn scissor(&self) -> Option<PixelRect> {
        let full = PixelRect::from_extent(self.extent);
        match self.damage {
            Damage::Whole => Some(full),
            Damage::Within(damage) => damage.intersect(full).map(PixelRect::covered_pixels),
            Damage::Nothing => None,
        }
    }

    #[must_use]
    pub const fn whole_frame_label(&self) -> Option<TimingLabel> {
        self.whole_frame_label
    }

    #[must_use]
    pub const fn commands(&self) -> SceneCommands<'session> {
        self.commands
    }
}
