//! TLA+ backend: generates a TLA+ module from the IR and a contract, runs the
//! official TLC model checker, and converts its counterexamples.

pub mod codegen;
pub mod tlc;
pub mod trace;

pub use codegen::{GeneratedModel, Options, Property, PropertyKind, generate};
