#![forbid(unsafe_code)]

//! Deterministic generation and service-manifest compilation.

use r9_nixcfg::EvaluatedGeneration;

/// In-memory result of compiling one generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerationBundle {
    pub manifest: String,
}

/// Placeholder until the generation compiler lands.
pub fn compile_generation(
    _gen_num: u32,
    _evaluated: &EvaluatedGeneration,
) -> Result<GenerationBundle, String> {
    Err("generation compiler not yet implemented".to_owned())
}
