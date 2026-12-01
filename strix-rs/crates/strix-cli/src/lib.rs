//! Early command-line surface of the Rust Strix engine.
//!
//! Only `strix doctor` exists so far: it validates the provider configuration
//! and connectivity before the scan loop arrives with a later phase.

pub mod doctor;
