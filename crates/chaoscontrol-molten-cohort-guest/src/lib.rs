//! Pure core of the per-guest Molten cohort wrapper.
//!
//! The wrapper binary owns every side effect: mounting, interface
//! configuration, spawning the node, signals and SDK hypercalls. This library
//! only admits the launch file, plans one guest's role from its `vm_id`,
//! splits and classifies the node's record stream, and decides whether a
//! producer drain may be final. See `docs/molten-cohort-guest-contract.md`.

pub mod launch;
pub mod relay;
