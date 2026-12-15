// SPDX-License-Identifier: GPL-3.0-only
use super::{OpenPass, Planning, TargetStart};
use crate::DrawError;
use crate::geometry::PixelRect;
use crate::primitive::LoweringScope;
use crate::scene::{DrawnArea, SceneCommands};

impl Planning<'_, '_> {
    pub(super) fn emit_discarded(
        &mut self,
        commands: SceneCommands<'_>,
        scope: LoweringScope,
        pass: &mut OpenPass,
    ) -> Result<(), DrawError> {
        let visible = pass.visible_within(scope);
        self.skipped_errors.clear();
        let written = match commands
            .drawn_area_collecting(
                scope.transform,
                self.on_scene_error
                    .is_some()
                    .then_some(&mut *self.skipped_errors),
            )?
            .placed_by(scope.placement())
        {
            DrawnArea::Nothing => None,
            DrawnArea::Within(area) => visible.and_then(|visible| area.intersect(visible)),
            DrawnArea::Everywhere => visible,
        };
        let Some(written) = written.map(PixelRect::covered_pixels) else {
            self.report_skipped();
            self.plan.culled_count += 1;
            return Ok(());
        };
        self.flush(pass);
        let mut scratch = OpenPass {
            target: pass.target.nested(),
            damage: pass.damage,
            enclosing: pass.enclosing.clone(),
            timed: pass.timed.clone(),
            scissor: self.target_scissor(written, 0.0, commands, scope.transform)?,
            start: Some(TargetStart::CopyOf(pass.target)),
            first_batch: self.plan.batches.len(),
            first_pass: self.plan.passes.len(),
        };
        self.flush(&mut scratch);
        self.emit(commands, scope, &mut scratch)?;
        self.close(&mut scratch)?;
        pass.first_batch = scratch.first_batch;
        Ok(())
    }
}
