// SPDX-License-Identifier: GPL-3.0-only
use super::{BlurOutput, ShaderProgram};
use crate::error::DrawShaderError;
use crate::shader_groups::ShaderGroup;
use crate::target::ShaderTarget;
use naga::Module;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BuiltinProgram {
    Draw(ShaderGroup),
    External,
    Blur(BlurOutput),
    Encode,
    Decode,
    Copy,
    Levels,
    ShadowMask,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BuiltinKey {
    program: BuiltinProgram,
    target: ShaderTarget,
}

struct CachedBuiltin {
    key: BuiltinKey,
    module: Arc<Module>,
    next: OnceLock<Box<Self>>,
}

static BUILTIN_MODULES: OnceLock<Box<CachedBuiltin>> = OnceLock::new();

impl BuiltinProgram {
    pub(super) const fn shader_program(self) -> ShaderProgram {
        match self {
            Self::Draw(group) => ShaderProgram::Draw(group),
            Self::External => ShaderProgram::External,
            Self::Blur(output) => ShaderProgram::Blur(output),
            Self::Encode => ShaderProgram::Encode,
            Self::Decode => ShaderProgram::Decode,
            Self::Copy => ShaderProgram::Copy,
            Self::Levels => ShaderProgram::Levels,
            Self::ShadowMask => ShaderProgram::ShadowMask,
        }
    }
}

pub(super) fn cached_module(
    program: BuiltinProgram,
    target: ShaderTarget,
    build: impl FnOnce() -> Result<Module, DrawShaderError>,
) -> Result<Arc<Module>, DrawShaderError> {
    let key = BuiltinKey { program, target };
    let mut cursor = &BUILTIN_MODULES;
    while let Some(entry) = cursor.get() {
        if entry.key == key {
            return Ok(Arc::clone(&entry.module));
        }
        cursor = &entry.next;
    }
    let module = Arc::new(build()?);
    let mut pending = Box::new(CachedBuiltin {
        key,
        module: Arc::clone(&module),
        next: OnceLock::new(),
    });
    loop {
        match cursor.set(pending) {
            Ok(()) => return Ok(module),
            Err(returned) => {
                pending = returned;
                let Some(entry) = cursor.get() else {
                    return Ok(module);
                };
                if entry.key == pending.key {
                    return Ok(Arc::clone(&entry.module));
                }
                cursor = &entry.next;
            }
        }
    }
}
