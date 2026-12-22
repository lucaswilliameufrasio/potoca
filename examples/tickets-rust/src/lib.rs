//! Ticket-platform case study, Rust variants.
//!
//! The same domain as `examples/tickets` (Go): [`correct`] implementations and
//! deliberately defective copies in [`buggy`] (each defect is marked `BUG`).
//! Plain Rust code: no annotations, macros or verification dependencies.
//!
//! Potoca's Rust frontend checks these types with the contracts in
//! `.potoca/contracts`. The tests below are ordinary tests: they enumerate
//! short call sequences, so they demonstrate the defects without proving
//! anything about longer ones.

pub mod buggy;
pub mod correct;

/// Errors shared by the inventory variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StockError {
    InvalidQuantity,
    SoldOut,
    NoReservation,
    NothingSold,
}
