// SPDX-License-Identifier: GPL-3.0-only
use std::collections::HashSet;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock, PoisonError};

#[derive(Debug, thiserror::Error)]
pub enum SpirvValError {
    #[error("cannot run spirv-val")]
    Run(#[source] std::io::Error),
    #[error("spirv-val refuses the words for Vulkan 1.1: {diagnostics}")]
    Refused { diagnostics: String },
}

fn validated_modules() -> &'static Mutex<HashSet<Box<[u32]>>> {
    static VALIDATED: OnceLock<Mutex<HashSet<Box<[u32]>>>> = OnceLock::new();
    VALIDATED.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn validate_spirv_words(words: &[u32]) -> Result<(), SpirvValError> {
    if validated_modules()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(words)
    {
        return Ok(());
    }
    let mut validator = Command::new("spirv-val")
        .args(["--target-env", "vulkan1.1", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(SpirvValError::Run)?;
    let bytes: Vec<u8> = (words.iter()).flat_map(|word| word.to_le_bytes()).collect();
    if let Some(mut input) = validator.stdin.take() {
        input.write_all(&bytes).map_err(SpirvValError::Run)?;
    }
    let verdict = validator.wait_with_output().map_err(SpirvValError::Run)?;
    if verdict.status.success() {
        let mut cache = validated_modules()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !cache.contains(words) {
            assert!(cache.insert(Box::from(words)));
        }
        Ok(())
    } else {
        Err(SpirvValError::Refused {
            diagnostics: String::from_utf8_lossy(&verdict.stderr).into_owned(),
        })
    }
}
