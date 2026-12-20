// SPDX-License-Identifier: GPL-3.0-only
use super::{
    Program, ProgramCall, ProgramId, ProgramLayer, ProgramRegisteredTwice, ReadsLayer,
    register_program,
};
use crate::DrawError;
use crate::color::WorkingColor;
use crate::geometry::{PixelExtent, PixelRect, RoundedRect};
use crate::paint::Paint;
use crate::planner::{FramePlanner, PassKind};
use crate::scalar::UnitInterval;
use crate::scene::{FrameSession, Group};
use lavashell_store::Store;

struct Darken;

impl Program for Darken {
    type Parameters = [f32; 2];
    type Element = [f32; 2];
    type Reads = ReadsLayer;
}

#[test]
fn group_with_a_program_composites_offscreen_with_the_program_and_its_parameters()
-> Result<(), DrawError> {
    let disjoint_children = [
        RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 4.0, 4.0)?),
        RoundedRect::sharp(PixelRect::from_edges(8.0, 8.0, 12.0, 12.0)?),
    ];
    let group = Group {
        program: Some(
            ProgramCall::<Darken>::new([0.25, 4.0], [[1.0, 2.0]], ReadsLayer::POINTWISE).into(),
        ),
        ..Group::with_opacity(UnitInterval::ONE)
    };
    let mut session = FrameSession::default();
    let mut draft = session.begin(PixelExtent::new(16, 16)?);
    draft.draw(|leaf| {
        leaf.grouped(group, |grouped| {
            for child in disjoint_children {
                grouped.fill_rounded_rect(child, Paint::solid(WorkingColor::TRANSPARENT));
            }
        });
    });
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    assert_eq!(plan.metrics().folded_groups, 0);
    let programs = (plan.passes().iter())
        .filter_map(|pass| match pass {
            PassKind::CompositeTarget(composite) => composite.program(),
            PassKind::Geometry(_) | PassKind::BackdropBlur(_) => None,
        })
        .map(|call| {
            let bytes = [call.parameters(), call.elements()].concat();
            (call.program(), bytes)
        })
        .collect::<Vec<_>>();
    let parameters = [0.25_f32, 4.0, 1.0, 2.0].map(f32::to_ne_bytes).concat();
    assert_eq!(programs, [(ProgramId::of::<Darken>(), parameters)]);
    Ok(())
}

#[test]
fn a_program_layer_contains_only_the_programs_registered_into_it()
-> Result<(), ProgramRegisteredTwice> {
    struct Unregistered;

    impl Program for Unregistered {
        type Parameters = ();
        type Element = ();
        type Reads = ReadsLayer;
    }

    let mut registered = Store::default();
    register_program::<Darken>(&mut registered, "");
    let programs = ProgramLayer::registered_in(&registered)?;
    assert!(programs.contains::<Darken>());
    assert!(!programs.contains::<Unregistered>());
    Ok(())
}

#[test]
fn a_program_type_registered_a_second_time_fails_the_program_layer_of_the_store() {
    let mut registered = Store::default();
    register_program::<Darken>(
        &mut registered,
        "fn run_program(local: vec2<f32>) -> vec4<f32> { return program_input(); }",
    );
    register_program::<Darken>(
        &mut registered,
        "fn run_program(local: vec2<f32>) -> vec4<f32> { return vec4<f32>(0.0); }",
    );
    assert!(matches!(
        ProgramLayer::registered_in(&registered),
        Err(ProgramRegisteredTwice { program }) if program == ProgramId::of::<Darken>()
    ));
}
