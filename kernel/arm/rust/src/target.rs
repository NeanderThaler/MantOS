//! Target identifiers shared by the ARM implementation and host tests.

/// Raspberry Pi target identity. Filesystem and scheduler implementations stay
/// in `process`; this type is also available to host-side adapter tests.
pub enum Pi {}
