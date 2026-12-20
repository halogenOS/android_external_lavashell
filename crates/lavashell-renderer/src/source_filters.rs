// SPDX-License-Identifier: GPL-3.0-only
use crate::bridge::BridgeError;
use crate::program_registrations::ProgramRegistrations;
use lavashell_core::prelude::{SourceFilter, SourceFilterId};
use lavashell_draw::{
    DrawError, LayerProgramCall, Program, ProgramCall, ProgramError, ProgramLayer, ReadsLayer,
    draw_error_from_program,
};
use lavashell_store::Store;
use std::sync::Arc;

type FilterDecoder = Arc<dyn Fn(&[f64]) -> Result<LayerProgramCall, DrawError> + Send + Sync>;

type FilterRegistrations = ProgramRegistrations<SourceFilterId, FilterDecoder>;

#[derive(Clone, Default)]
pub(crate) struct SourceFilters(FilterRegistrations);

impl SourceFilters {
    pub fn registered_in(
        registered: &Store,
        programs: &ProgramLayer,
    ) -> Result<Self, crate::Error> {
        (FilterRegistrations::registered_in(registered, programs))
            .map(Self)
            .map_err(crate::Error::DuplicateSourceFilter)
    }

    pub fn program_call(&self, filter: &SourceFilter) -> Result<LayerProgramCall, BridgeError> {
        let decode =
            (self.0.decoder(filter.id)).ok_or(BridgeError::UnregisteredSourceFilter(filter.id))?;
        Ok(decode(&filter.parameters)?)
    }
}

pub(crate) fn register_source_filter<P: Program<Reads = ReadsLayer>>(
    registered: &mut Store,
    id: SourceFilterId,
    decode: fn(&[f64]) -> Result<P::Parameters, ProgramError>,
) {
    FilterRegistrations::register::<P>(
        registered,
        id,
        Arc::new(move |parameters| {
            Ok(ProgramCall::<P>::new(
                decode(parameters).map_err(draw_error_from_program)?,
                [],
                ReadsLayer::POINTWISE,
            )
            .into())
        }),
    );
}
