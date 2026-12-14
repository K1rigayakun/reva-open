//! Runtime policy: the Safe Mode state machine, the leases it can cancel, and the explicit
//! confirmation of one concrete operation.
//!
//! Consent itself is the `granted` list of `registry::PolicySnapshot`, owned by `AppCore`.

pub mod action_confirmation;
pub mod leases;
pub mod safe_mode;
