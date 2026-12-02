//! `sys-core` — Zero-GUI Windows telemetry, process management, deep inspection,
//! and IFEO / native Task Manager escape hatch engine for `rustmgr`.

/// Crate version string.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_populated() {
        assert!(!VERSION.is_empty());
    }
}
