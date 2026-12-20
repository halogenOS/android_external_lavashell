// SPDX-License-Identifier: GPL-3.0-only
use super::{EntryPointWordsFailure, entry_point_words};
use lavashell_draw_shaders::{ShaderFeature, ShaderProgram, ShaderTarget};
use lavashell_enum_values::FlagSet;
use lavashell_test_draw_programs::every_program;
use lavashell_test_vulkan::{SizeQuery, size_queries_in};

fn bounds_frame_words(program: ShaderProgram) -> bool {
    match program {
        ShaderProgram::Draw(group) => {
            let features = group.features();
            features.contains(ShaderFeature::Edges) || features.contains(ShaderFeature::Gradient)
        }
        ShaderProgram::External | ShaderProgram::Registered(_) => true,
        ShaderProgram::Blur(_)
        | ShaderProgram::Encode
        | ShaderProgram::Decode
        | ShaderProgram::Copy
        | ShaderProgram::Levels
        | ShaderProgram::ShadowMask => false,
    }
}

#[test]
fn only_frame_loop_bounded_fragment_entry_points_query_buffer_length()
-> Result<(), EntryPointWordsFailure> {
    for program in every_program(ShaderTarget::VULKAN)? {
        let may_query = bounds_frame_words(program.id());
        for compiled in entry_point_words(&program) {
            let (entry, words) = compiled?;
            let is_vertex = program
                .module()
                .entry_points
                .iter()
                .any(|point| point.name == entry && point.stage == naga::ShaderStage::Vertex);
            let queries = size_queries_in(words.words()).map_err(|source| {
                EntryPointWordsFailure::SizeQueries {
                    entry: entry.to_owned(),
                    source,
                }
            })?;
            if is_vertex || !may_query {
                assert!(!queries.contains(&SizeQuery::BufferLength), "{entry}");
            }
        }
    }
    Ok(())
}
