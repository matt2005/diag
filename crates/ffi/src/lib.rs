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
    IdentityEcuMismatch,
    IdentityMismatch,
    IdentityUnknown,
    ConfirmationDeclined,
    TokenMismatch,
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
            opencardev_core::RefusalReason::IdentityEcuMismatch => Self::IdentityEcuMismatch,
            opencardev_core::RefusalReason::IdentityMismatch => Self::IdentityMismatch,
            opencardev_core::RefusalReason::IdentityUnknown => Self::IdentityUnknown,
            opencardev_core::RefusalReason::ConfirmationDeclined => Self::ConfirmationDeclined,
            opencardev_core::RefusalReason::TokenMismatch => Self::TokenMismatch,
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

/// What one ECU answered to a functional request: the data bytes, or why its reply
/// was refused.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum EcuOutcome {
    Data { bytes: Vec<u8> },
    Failed { error: FfiError },
}

/// FFI form of `opencardev_services::obd::EcuReply`: one responding ECU.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EcuReading {
    /// The response CAN ID the reply arrived on (0x7E8 to 0x7EF).
    pub id: u32,
    pub outcome: EcuOutcome,
}

/// Reads one mode 01 PID from every ECU that answers. A silent bus gives an empty
/// list; a refused reply is that ECU's `Failed` entry. Only a failure of the call
/// itself is `Err`.
///
/// UniFFI cannot export a `&mut dyn FunctionalMessageLink`, and this crate has no
/// link handle yet, so this is a plain function for the future handle to call.
pub fn functional_current_data(
    link: &mut dyn opencardev_link::FunctionalMessageLink,
    pid: u8,
) -> Result<Vec<EcuReading>, FfiError> {
    let replies = opencardev_services::obd::functional_current_data(
        link,
        opencardev_services::exchange::Timing::default(),
        pid,
    )?;
    Ok(replies
        .into_iter()
        .map(|reply| EcuReading {
            id: reply.id,
            outcome: match reply.data {
                Ok(bytes) => EcuOutcome::Data { bytes },
                Err(error) => EcuOutcome::Failed {
                    error: error.into(),
                },
            },
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use opencardev_core::{CoreError, TransportReason as CoreReason};
    use opencardev_link::{FunctionalMessageLink, FunctionalReply, FunctionalResponder};

    use super::*;

    /// A scripted functional link: it returns the canned replies. No transport or
    /// hardware is involved.
    struct ScriptedLink(Vec<FunctionalReply>);

    impl FunctionalMessageLink for ScriptedLink {
        fn request_functional(
            &mut self,
            _functional_id: u32,
            _payload: &[u8],
            _responders: &[FunctionalResponder],
            _timeout: Duration,
        ) -> Result<Vec<FunctionalReply>, CoreError> {
            Ok(std::mem::take(&mut self.0))
        }
    }

    fn reply(id: u32, payload: &[u8]) -> FunctionalReply {
        FunctionalReply {
            id,
            payload: Ok(payload.to_vec()),
        }
    }

    #[test]
    fn functional_read_returns_one_ecu_with_its_data() {
        let mut link = ScriptedLink(vec![reply(0x7E8, &[0x41, 0x0C, 0x1A, 0xF8])]);
        assert_eq!(
            functional_current_data(&mut link, 0x0C),
            Ok(vec![EcuReading {
                id: 0x7E8,
                outcome: EcuOutcome::Data {
                    bytes: vec![0x1A, 0xF8],
                },
            }])
        );
    }

    #[test]
    fn functional_read_keeps_each_ecu_under_its_own_id_and_error() {
        let mut link = ScriptedLink(vec![
            reply(0x7E8, &[0x41, 0x0C, 0x1A, 0xF8]),
            reply(0x7E9, &[0x7F, 0x01, 0x12]),
        ]);
        assert_eq!(
            functional_current_data(&mut link, 0x0C),
            Ok(vec![
                EcuReading {
                    id: 0x7E8,
                    outcome: EcuOutcome::Data {
                        bytes: vec![0x1A, 0xF8],
                    },
                },
                EcuReading {
                    id: 0x7E9,
                    outcome: EcuOutcome::Failed {
                        error: FfiError::NegativeResponse {
                            service: 0x01,
                            code: 0x12,
                        },
                    },
                },
            ])
        );
    }

    #[test]
    fn functional_read_of_a_silent_bus_is_an_empty_list() {
        let mut link = ScriptedLink(vec![]);
        assert_eq!(functional_current_data(&mut link, 0x0C), Ok(vec![]));
    }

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
