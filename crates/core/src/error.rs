// SPDX-License-Identifier: GPL-3.0-only
/// Why a transport failed, in terms that do not depend on the platform (AD-9).
///
/// Android maps its BLE, USB, and Bluetooth errors onto these reasons, so the
/// Kotlin side can branch on them without parsing text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportReason {
    Disconnected,
    PermissionDenied,
    RadioOff,
    Other,
}

/// The check that stopped a write in preflight (AD-5). A missing transport
/// capability is reported as `CoreError::Unsupported`, not here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalReason {
    /// No explicit vehicle, or a blank one.
    ExplicitVehicle,
    /// The identity was read from a different ECU than the one the write targets.
    IdentityEcuMismatch,
    /// The ECU identity contradicts the selected vehicle.
    IdentityMismatch,
    /// The ECU identity could not be verified and no override was given.
    IdentityUnknown,
    /// The user declined the confirmation.
    ConfirmationDeclined,
    /// A token was presented for a different session, ECU, or action than the
    /// one preflight authorised.
    TokenMismatch,
}

/// The one error type the core returns. Variant names are part of the FFI
/// contract (AD-9); rename one only with a deliberate breaking change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    Transport {
        reason: TransportReason,
    },
    /// The transport cannot do this, as declared by its capabilities (AD-7).
    Unsupported {
        capability: &'static str,
    },
    /// The adapter refused the request. `code` is the adapter's own status code.
    Adapter {
        code: u32,
        description: String,
    },
    /// The caller passed a value that is malformed on its face.
    InvalidArgument {
        what: &'static str,
    },
    /// The peer or the bus broke the link protocol: a frame that breaks the
    /// framing rules, an out-of-sequence frame, or a flow-control overflow.
    Protocol {
        what: &'static str,
    },
    /// The ECU refused the request with a negative response (`0x7F`, ISO 14229-1
    /// §7.5). `service` is the refused service identifier and `code` the NRC.
    NegativeResponse {
        service: u8,
        code: u8,
    },
    Timeout,
    /// Preflight refused a write; `reason` names the check that stopped it.
    NotAuthorized {
        reason: RefusalReason,
    },
    SessionClosed,
}
