//! Panic-isolation guard for all `docintel-ffi` boundary entry points (`ADR-002`).

use std::panic::{self, AssertUnwindSafe};

use docintel_types::{DocIntelError, DocIntelResult};

/// Executes `f` inside `std::panic::catch_unwind`, converting any unexpected panic
/// into a redacted [`DocIntelError::EngineFailure`] so panics never abort the host process.
pub fn ffi_guard<T, F>(subsystem: &str, f: F) -> DocIntelResult<T>
where
    F: FnOnce() -> DocIntelResult<T>,
{
    match panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(_) => Err(DocIntelError::EngineFailure {
            subsystem: subsystem.to_string(),
            code: "PANIC_CAUGHT".to_string(),
            detail: "internal Rust panic isolated at FFI boundary".to_string(),
        }),
    }
}

/// Executes a fallible FFI operation inside [`ffi_guard`] and formats errors safely for Dart.
pub fn ffi_boundary<T, F>(subsystem: &str, f: F) -> Result<T, String>
where
    F: FnOnce() -> DocIntelResult<T>,
{
    ffi_guard(subsystem, f).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_guard_passes_normal_values_and_errors() {
        let ok_val = ffi_guard("ffi", || Ok(42_u32));
        assert_eq!(ok_val, Ok(42));

        let err_val: DocIntelResult<u32> = ffi_guard("ffi", || {
            Err(DocIntelError::invalid_input("BAD_INPUT", "redacted detail"))
        });
        assert_eq!(
            err_val,
            Err(DocIntelError::invalid_input("BAD_INPUT", "redacted detail"))
        );
    }

    #[test]
    fn ffi_guard_isolates_panics_into_typed_redacted_error() {
        #[allow(clippy::panic)]
        let panicked: DocIntelResult<()> = ffi_guard("ffi", || {
            panic!("sensitive document text should never leak across FFI");
        });

        assert_eq!(
            panicked,
            Err(DocIntelError::EngineFailure {
                subsystem: "ffi".to_string(),
                code: "PANIC_CAUGHT".to_string(),
                detail: "internal Rust panic isolated at FFI boundary".to_string(),
            })
        );

        #[allow(clippy::panic)]
        let boundary_err: Result<(), String> = ffi_boundary("pdf", || {
            panic!("secret path C:/users/alice/private.pdf");
        });
        assert_eq!(
            boundary_err,
            Err("engine failure in pdf [PANIC_CAUGHT]: internal Rust panic isolated at FFI boundary".to_string())
        );
    }
}
