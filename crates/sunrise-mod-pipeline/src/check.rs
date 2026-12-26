//! Backend translation checks and located diagnostics for mod render pipeline GLSL programs.
use naga::ShaderStage;
use naga::valid::{Capabilities, ModuleInfo, ValidationFlags, Validator};
use std::fmt;

/// What is wrong, and where: a file by its asset path (`assets/<namespace>/<path>`, an `#include`d
/// file's too), with the 1-based line and column when known (0 when not). Its display names the
/// shader stage when the problem is specific to one stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub file: String,
    pub line: usize,
    pub column: usize,
    /// The shader stage responsible, or `None` for a program-wide or unattributed problem.
    pub stage: Option<ShaderStage>,
    /// The refusal without a stage prefix.
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = sunrise_glsl::shader_message(self.stage, &self.message);
        if self.line == 0 {
            write!(f, "{}: {message}", self.file)
        } else {
            write!(f, "{}:{}:{}: {message}", self.file, self.line, self.column)
        }
    }
}

/// A refusal at the file as a whole, attributed to `stage` when known.
pub fn problem(file: &str, stage: Option<ShaderStage>, message: impl Into<String>) -> Problem {
    Problem {
        file: file.to_owned(),
        line: 0,
        column: 0,
        stage,
        message: message.into(),
    }
}

/// The SPIR-V version the engine's Vulkan backend writes: 1.3, the first with subgroup operations
/// in its core. The check translates for exactly the targets the engine ships (#7202), so it
/// neither accepts a shader they would refuse nor refuses one they take. The three values
/// are the writer options `sunrise-shaders` checks its translated shaders against
/// (`check_shipped_writers` in `crates/sunrise-shaders/src/translate/mod.rs`).
pub const SPIRV_VERSION: (u8, u8) = (1, 3);
/// The Metal Shading Language version the engine's Metal backend writes: 2.4.
pub const MSL_VERSION: (u8, u8) = (2, 4);
/// The HLSL shader model the engine's DirectX 12 backend writes: 6.0, the first with wave
/// (subgroup) operations.
pub const HLSL_SHADER_MODEL: naga::back::hlsl::ShaderModel = naga::back::hlsl::ShaderModel::V6_0;

/// Validates `module` and translates every entry point for Vulkan (SPIR-V [`SPIRV_VERSION`]),
/// Metal (MSL [`MSL_VERSION`]) and DirectX 12 (HLSL [`HLSL_SHADER_MODEL`]), catching backend
/// panics so a mod shader never takes down the game or `cargo sunrise-mod check`. Returns each
/// refusal as `<backend> refuses it: <reason>`.
pub fn translate_backends(module: &naga::Module) -> Vec<String> {
    let info = match Validator::new(ValidationFlags::all(), Capabilities::all()).validate(module) {
        Ok(info) => info,
        Err(err) => return vec![format!("validation failed: {err}")],
    };
    translate_validated(module, &info)
}

fn translate_validated(module: &naga::Module, info: &ModuleInfo) -> Vec<String> {
    let mut problems = Vec::new();
    for e in &module.entry_points {
        let fail = |backend: &str, err: String| format!("{backend} refuses it: {err}");
        let spv = refusal(|| {
            naga::back::spv::write_vec(
                module,
                info,
                &naga::back::spv::Options {
                    lang_version: SPIRV_VERSION,
                    ..Default::default()
                },
                Some(&naga::back::spv::PipelineOptions {
                    shader_stage: e.stage,
                    entry_point: e.name.clone(),
                }),
            )
        });
        let msl = refusal(|| {
            naga::back::msl::write_string(
                module,
                info,
                &naga::back::msl::Options {
                    lang_version: MSL_VERSION,
                    ..Default::default()
                },
                &naga::back::msl::PipelineOptions {
                    entry_point: Some((e.stage, e.name.clone())),
                    ..Default::default()
                },
            )
        });
        let hlsl = refusal(|| {
            naga::back::hlsl::Writer::new(
                &mut String::new(),
                &naga::back::hlsl::Options {
                    shader_model: HLSL_SHADER_MODEL,
                    ..Default::default()
                },
                &naga::back::hlsl::PipelineOptions {
                    entry_point: Some((e.stage, e.name.clone())),
                },
            )
            .write(module, info, None)
        });
        for (backend, err) in [
            ("Vulkan (SPIR-V)", spv),
            ("Metal", msl),
            ("DirectX 12 (HLSL)", hlsl),
        ] {
            if let Some(err) = err {
                problems.push(fail(backend, err));
            }
        }
        if !problems.is_empty() {
            return problems;
        }
    }
    problems
}

/// Why a backend refused: its error, or the panic of a backend that cannot translate a shader it
/// was given (a mod's shader must never take the game or the tool down).
fn refusal<T, E: fmt::Display>(translate: impl FnOnce() -> Result<T, E>) -> Option<String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(translate)) {
        Ok(result) => result.err().map(|e| e.to_string()),
        Err(panic) => Some(format!(
            "it panicked: {}",
            panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or(panic.downcast_ref::<&str>().copied())
                .unwrap_or("no reason given")
        )),
    }
}
