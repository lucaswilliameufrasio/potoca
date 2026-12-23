//! Shared vocabulary of Potoca: verification statuses, results, counterexamples,
//! and the sandboxed process runner used to drive external tools.

pub mod files;
pub mod process;
pub mod result;
pub mod sarif;

pub use result::*;

/// Version of the JSON result format written by `--format json` and stored in
/// `.potoca/out/results/`.
pub const RESULT_FORMAT_VERSION: u32 = 1;
