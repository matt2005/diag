//! UniFFI exports for Kotlin and Swift (architecture AD-9).
//!
//! This is the only crate that depends on `uniffi`. It maps core types onto
//! FFI-safe types, so the core never carries UniFFI annotations.

uniffi::setup_scaffolding!();

/// The core version, so the Android app can check it matches its bindings.
#[uniffi::export]
pub fn core_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// FFI form of `opencardev_core::TransportReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TransportReason {
    Disconnected,
    PermissionDenied,
    RadioOff,
    Other,
}

/// FFI form of `opencardev_core::RefusalReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RefusalReason {
    ExplicitVehicle,
    IdentityMismatch,
    IdentityUnknown,
    ConfirmationDeclined,
}

/// FFI form of `opencardev_core::CoreError`. Variant names are the stable
/// contract with Kotlin (AD-9).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum FfiError {
    Transport { reason: TransportReason },
    Unsupported { capability: String },
    Adapter { code: u32, description: String },
    InvalidArgument { what: String },
    Protocol { what: String },
    NegativeResponse { service: u8, code: u8 },
    Timeout,
    NotAuthorized { reason: RefusalReason },
    SessionClosed,
}

impl From<opencardev_core::TransportReason> for TransportReason {
    fn from(reason: opencardev_core::TransportReason) -> Self {
        match reason {
            opencardev_core::TransportReason::Disconnected => Self::Disconnected,
            opencardev_core::TransportReason::PermissionDenied => Self::PermissionDenied,
            opencardev_core::TransportReason::RadioOff => Self::RadioOff,
            opencardev_core::TransportReason::Other => Self::Other,
        }
    }
}

impl From<opencardev_core::RefusalReason> for RefusalReason {
    fn from(reason: opencardev_core::RefusalReason) -> Self {
        match reason {
            opencardev_core::RefusalReason::ExplicitVehicle => Self::ExplicitVehicle,
            opencardev_core::RefusalReason::IdentityMismatch => Self::IdentityMismatch,
            opencardev_core::RefusalReason::IdentityUnknown => Self::IdentityUnknown,
            opencardev_core::RefusalReason::ConfirmationDeclined => Self::ConfirmationDeclined,
        }
    }
}

impl From<opencardev_core::CoreError> for FfiError {
    fn from(error: opencardev_core::CoreError) -> Self {
        use opencardev_core::CoreError;
        match error {
            CoreError::Transport { reason } => Self::Transport {
                reason: reason.into(),
            },
            CoreError::Unsupported { capability } => Self::Unsupported {
                capability: capability.to_string(),
            },
            CoreError::Adapter { code, description } => Self::Adapter { code, description },
            CoreError::InvalidArgument { what } => Self::InvalidArgument {
                what: what.to_string(),
            },
            CoreError::Protocol { what } => Self::Protocol {
                what: what.to_string(),
            },
            CoreError::NegativeResponse { service, code } => {
                Self::NegativeResponse { service, code }
            }
            CoreError::Timeout => Self::Timeout,
            CoreError::NotAuthorized { reason } => Self::NotAuthorized {
                reason: reason.into(),
            },
            CoreError::SessionClosed => Self::SessionClosed,
        }
    }
}

#[cfg(test)]
mod tests {
    use opencardev_core::{CoreError, TransportReason as CoreReason};

    use super::*;

    #[test]
    fn core_errors_keep_their_variant_names_across_the_boundary() {
        assert_eq!(
            FfiError::from(CoreError::Transport {
                reason: CoreReason::RadioOff,
            }),
            FfiError::Transport {
                reason: TransportReason::RadioOff,
            }
        );
        assert_eq!(
            FfiError::from(CoreError::NotAuthorized {
                reason: opencardev_core::RefusalReason::IdentityUnknown,
            }),
            FfiError::NotAuthorized {
                reason: RefusalReason::IdentityUnknown,
            }
        );
    }

    #[test]
    fn core_version_matches_the_crate_version() {
        assert_eq!(core_version(), env!("CARGO_PKG_VERSION"));
    }
}
