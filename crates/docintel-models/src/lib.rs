//! Isolated local model registry, offline model import, and opt-in Ed25519 + SHA-256 verified HTTPS downloads.
//!
//! This is the ONLY workspace crate permitted opt-in network dependencies (`deny.toml`),
//! and it must NEVER accept document objects, page buffers, filenames, or OCR text.
//! Full implementation scheduled in Stage `6.5`–`6.6`.

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-models`.
pub const fn subsystem_info() -> SubsystemInfo {
    SubsystemInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        network_permitted: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_is_isolated_updater_crate() {
        let info = subsystem_info();
        assert_eq!(info.name, "docintel-models");
        assert!(info.network_permitted);
    }
}
