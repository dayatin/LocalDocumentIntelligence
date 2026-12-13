//! Pure-Rust primary document image decoding and restoration pipeline (`ADR-004`).
//!
//! Zero network dependencies permitted. Full implementation scheduled in Stage `3`.

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-image`.
pub const fn subsystem_info() -> SubsystemInfo {
    SubsystemInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        network_permitted: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_subsystem_is_offline() {
        let info = subsystem_info();
        assert_eq!(info.name, "docintel-image");
        assert!(!info.network_permitted);
    }
}
