// SPDX-License-Identifier: GPL-3.0-only
use crate::shader_codes::{ShaderCode, ShapeKind};
use crate::{
    BlendRoute, Brushing, DrawShaderError, DualSource, MenuGroup, Program, ShaderResource,
    ShaderTarget,
};
use lavashell_draw::BlendMode;
use naga::{Block, Expression, Function, Handle, Literal, Module, Statement};

fn direct_callees<'module>(module: &'module Module, block: &Block) -> Vec<&'module str> {
    let mut callees = Vec::new();
    for statement in block {
        match statement {
            Statement::Call { function, .. } => {
                if let Some(name) = module.functions[*function].name.as_deref() {
                    callees.push(name);
                }
            }
            Statement::Block(inner) => callees.extend(direct_callees(module, inner)),
            Statement::If { accept, reject, .. } => {
                callees.extend(direct_callees(module, accept));
                callees.extend(direct_callees(module, reject));
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    callees.extend(direct_callees(module, &case.body));
                }
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                callees.extend(direct_callees(module, body));
                callees.extend(direct_callees(module, continuing));
            }
            _ => {}
        }
    }
    callees
}

fn find_function<'module>(module: &'module Module, name: &str) -> Option<&'module Function> {
    module
        .functions
        .iter()
        .find_map(|(_, function)| (function.name.as_deref() == Some(name)).then_some(function))
}

fn function_callees<'module>(module: &'module Module, name: &str) -> Option<Vec<&'module str>> {
    find_function(module, name).map(|function| direct_callees(module, &function.body))
}

fn u32_constant(module: &Module, function: &Function, handle: Handle<Expression>) -> Option<u32> {
    match function.expressions[handle] {
        Expression::Literal(Literal::U32(value)) => Some(value),
        Expression::Constant(constant) => {
            match module.global_expressions[module.constants[constant].init] {
                Expression::Literal(Literal::U32(value)) => Some(value),
                _ => None,
            }
        }
        _ => None,
    }
}

fn returned_shape_kinds(module: &Module, function: &Function, block: &Block) -> Vec<u32> {
    let mut kinds = Vec::new();
    for statement in block {
        match statement {
            Statement::Return { value: Some(value) } => {
                if let Expression::Compose { ref components, .. } = function.expressions[*value]
                    && let Some(&first) = components.first()
                    && let Some(kind) = u32_constant(module, function, first)
                {
                    kinds.push(kind);
                }
            }
            Statement::Block(inner) => {
                kinds.extend(returned_shape_kinds(module, function, inner));
            }
            Statement::If { accept, reject, .. } => {
                kinds.extend(returned_shape_kinds(module, function, accept));
                kinds.extend(returned_shape_kinds(module, function, reject));
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    kinds.extend(returned_shape_kinds(module, function, &case.body));
                }
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                kinds.extend(returned_shape_kinds(module, function, body));
                kinds.extend(returned_shape_kinds(module, function, continuing));
            }
            _ => {}
        }
    }
    kinds
}

fn function_returned_shape_kinds(module: &Module, name: &str) -> Option<Vec<u32>> {
    find_function(module, name)
        .map(|function| returned_shape_kinds(module, function, &function.body))
}

#[test]
fn fields_and_full_resolve_shape_field_before_sweep_and_keep_shape_region_free_of_field_region()
-> Result<(), DrawShaderError> {
    for menu in [MenuGroup::Fields, MenuGroup::Full] {
        let program = Program::parse_draw(menu.group(), ShaderTarget::VULKAN)?;
        let module = program.module();

        let covered_callees = function_callees(module, "covered_area");
        assert!(
            covered_callees.as_ref().is_some_and(|callees| {
                callees
                    .iter()
                    .filter(|&&name| name == "resolved_regions")
                    .count()
                    == 1
                    && callees
                        .iter()
                        .filter(|&&name| name == "sweep_covered_area")
                        .count()
                        == 1
                    && !callees.contains(&"field_shape")
            }),
            "{menu:?} covered_area callees: {covered_callees:?}"
        );

        assert_eq!(
            function_callees(module, "resolved_regions"),
            Some(vec!["field_shape"]),
            "{menu:?}"
        );

        let shape_region_callees = function_callees(module, "shape_region");
        assert!(
            shape_region_callees
                .as_ref()
                .is_some_and(|callees| !callees.contains(&"field_region")),
            "{menu:?} shape_region callees: {shape_region_callees:?}"
        );
    }

    let curves_program = Program::parse_draw(MenuGroup::Curves.group(), ShaderTarget::VULKAN)?;
    assert_eq!(
        function_callees(curves_program.module(), "resolved_regions"),
        Some(Vec::new())
    );

    let fields_program = Program::parse_draw(MenuGroup::Fields.group(), ShaderTarget::VULKAN)?;
    assert!(find_function(fields_program.module(), "field_region").is_none());
    assert!(find_function(fields_program.module(), "member_region").is_none());
    assert_eq!(
        function_returned_shape_kinds(fields_program.module(), "member_shape"),
        Some(vec![ShapeKind::RoundedRect.code()])
    );

    let full_program = Program::parse_draw(MenuGroup::Full.group(), ShaderTarget::VULKAN)?;
    let outline_clip_callees = function_callees(full_program.module(), "outline_clip");
    assert!(
        outline_clip_callees
            .as_ref()
            .is_some_and(|callees| callees.contains(&"field_region")),
        "Full outline_clip callees: {outline_clip_callees:?}"
    );
    assert_eq!(
        function_returned_shape_kinds(full_program.module(), "member_shape"),
        Some(vec![ShapeKind::Path.code(), ShapeKind::RoundedRect.code()])
    );
    Ok(())
}

#[test]
fn frame_word_bounds_validate_across_targets_and_stay_absent_from_non_looping_groups()
-> Result<(), DrawShaderError> {
    let route = BlendRoute::SingleSource(BlendMode::SrcOver);
    let shape_entry = Brushing::Shape.fragment_entry(route);
    let targets = [
        ShaderTarget::VULKAN,
        ShaderTarget::webgpu(DualSource::Unsupported),
        ShaderTarget::webgl2(
            ShaderResource::UniformConstants.binding(),
            DualSource::Unsupported,
        ),
    ];

    for target in targets {
        for menu in [MenuGroup::Fields, MenuGroup::Full, MenuGroup::RectGradients] {
            let program = Program::parse_draw(menu.group(), target)?;
            let compiled = program.entry_point(shape_entry)?;
            assert!(
                find_function(compiled.module(), "frame_word_count").is_some(),
                "{target:?} {menu:?}"
            );
            assert!(
                find_function(compiled.module(), "remaining_frame_words").is_some(),
                "{target:?} {menu:?}"
            );
        }

        for menu in [
            MenuGroup::Rects,
            MenuGroup::PartialRects,
            MenuGroup::AxisRounded,
            MenuGroup::PureShadows,
        ] {
            let program = Program::parse_draw(menu.group(), target)?;
            assert!(
                find_function(program.module(), "frame_word_count").is_none(),
                "{target:?} {menu:?}"
            );
            assert!(
                find_function(program.module(), "remaining_frame_words").is_none(),
                "{target:?} {menu:?}"
            );
        }
    }
    Ok(())
}
