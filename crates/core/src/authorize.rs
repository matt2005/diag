//! Write-class actions and the `Authorized<T>` token (AD-5).
//!
//! A write operation takes an `Authorized<T>` and nothing else. Only the
//! preflight module can create one: `Authorized::grant` needs a
//! [`PreflightSeal`], and that type can be built only inside `preflight.rs`.
//! `Authorized<T>` does not implement `Clone`, `Copy`, or `Default`, so one
//! preflight result authorizes one operation.

use crate::preflight::PreflightSeal;

/// Write-class actions the architecture gates (AD-5, OD-14).
///
/// Read-only services (UDS 0x10, 0x3E, 0x22, 0x19; OBD 01, 03, 07, 09, 0A) are
/// not listed here, because they never reach preflight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteAction {
    /// UDS ECU reset (0x11).
    EcuReset,
    /// Clearing stored diagnostic trouble codes (UDS 0x14, OBD mode 04).
    ClearDtcs,
    /// UDS WriteDataByIdentifier (0x2E).
    WriteDataByIdentifier,
    /// UDS RoutineControl (0x31).
    RoutineControl,
    /// UDS RequestDownload (0x34), the start of a programming sequence.
    RequestDownload,
    /// UDS TransferData (0x36), the data phase of a programming sequence.
    TransferData,
    /// Driving an adapter output pin. Needs the transport's `pin_control`.
    PinDrive,
    /// Driving the adapter's programming voltage. Needs `programming_voltage`.
    ProgrammingVoltage,
}

/// How an action is classified for the gate.
///
/// Every gated action is write-class, so preflight is required for each one.
/// Read-only requests have no variant here and do not pass through this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionClass {
    Write,
}

impl WriteAction {
    /// Every gated action, in declaration order.
    pub const ALL: [WriteAction; 8] = [
        Self::EcuReset,
        Self::ClearDtcs,
        Self::WriteDataByIdentifier,
        Self::RoutineControl,
        Self::RequestDownload,
        Self::TransferData,
        Self::PinDrive,
        Self::ProgrammingVoltage,
    ];

    /// The stable name shown to the user and written into prompts. Do not rename
    /// one without a deliberate change, because it appears in confirmations.
    pub fn name(self) -> &'static str {
        match self {
            Self::EcuReset => "ecu_reset",
            Self::ClearDtcs => "clear_dtcs",
            Self::WriteDataByIdentifier => "write_data_by_identifier",
            Self::RoutineControl => "routine_control",
            Self::RequestDownload => "request_download",
            Self::TransferData => "transfer_data",
            Self::PinDrive => "pin_drive",
            Self::ProgrammingVoltage => "programming_voltage",
        }
    }

    pub fn class(self) -> ActionClass {
        match self {
            Self::EcuReset
            | Self::ClearDtcs
            | Self::WriteDataByIdentifier
            | Self::RoutineControl
            | Self::RequestDownload
            | Self::TransferData
            | Self::PinDrive
            | Self::ProgrammingVoltage => ActionClass::Write,
        }
    }
}

/// The vehicle the user explicitly named for this write (AD-5).
///
/// There is no default. Preflight refuses a request that carries no vehicle, and
/// a blank value counts as none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VehicleSelection {
    /// A 17-character VIN, as the user supplied or as read from the vehicle.
    Vin(String),
    /// A vehicle identity the user named, for vehicles without a readable VIN.
    Named(String),
}

impl VehicleSelection {
    pub fn label(&self) -> &str {
        match self {
            Self::Vin(value) | Self::Named(value) => value,
        }
    }
}

/// The ECU a write is addressed to: the ISO-TP transmit identifier the tester
/// uses for it (see `IsoTpAddressing::transmit_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EcuAddress(pub u32);

/// What preflight checked, and therefore what the token permits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteAuthorisation {
    action: WriteAction,
    vehicle: VehicleSelection,
    ecu: EcuAddress,
}

impl WriteAuthorisation {
    pub(crate) fn new(action: WriteAction, vehicle: VehicleSelection, ecu: EcuAddress) -> Self {
        Self {
            action,
            vehicle,
            ecu,
        }
    }

    pub fn action(&self) -> WriteAction {
        self.action
    }

    pub fn vehicle(&self) -> &VehicleSelection {
        &self.vehicle
    }

    pub fn ecu(&self) -> EcuAddress {
        self.ecu
    }
}

/// Proof that preflight checked one write action (AD-5).
///
/// The fields are private to this module, so nothing outside it can build the
/// value directly. `grant` needs a [`PreflightSeal`] that only the preflight
/// module can construct, so preflight is the only caller that can produce one.
/// The type has no `Clone`, `Copy`, or `Default`.
///
/// Doc-tests compile as an external crate, so these check what code outside
/// the crate can do. The struct literal is refused because the fields are
/// private:
///
/// ```compile_fail
/// use opencardev_core::{Authorized, WriteAction};
/// let _token = Authorized { value: 0u8, action: WriteAction::EcuReset };
/// ```
///
/// `grant` is `pub(crate)`, so it cannot be called from outside the crate:
///
/// ```compile_fail
/// use opencardev_core::{Authorized, WriteAction};
/// let _token = Authorized::grant(todo!(), 0u8, WriteAction::EcuReset);
/// ```
///
/// `PreflightSeal` is not exported, so nobody outside the crate can name it:
///
/// ```compile_fail
/// use opencardev_core::PreflightSeal;
/// ```
///
/// Inside the crate, `PreflightSeal`'s field is private to `preflight.rs`, so
/// the compiler refuses `PreflightSeal(())` in any other module. A doc-test
/// cannot reach crate-private items, so that case rests on the language rule.
#[derive(Debug)]
pub struct Authorized<T> {
    value: T,
    action: WriteAction,
}

impl<T> Authorized<T> {
    /// Called only from `preflight::authorize_write`. The seal argument is the
    /// reason this is unreachable from the rest of the crate.
    pub(crate) fn grant(_seal: PreflightSeal, value: T, action: WriteAction) -> Self {
        Self { value, action }
    }

    /// The value preflight approved, by reference.
    pub fn value(&self) -> &T {
        &self.value
    }

    /// The action this token permits.
    pub fn action(&self) -> WriteAction {
        self.action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_lists_every_variant_exactly_once() {
        // The exhaustive match stops compiling when a variant is added without
        // updating this test, and the index check catches a missing or
        // duplicated entry in ALL.
        let mut seen = [false; 8];
        for action in WriteAction::ALL {
            let index = match action {
                WriteAction::EcuReset => 0,
                WriteAction::ClearDtcs => 1,
                WriteAction::WriteDataByIdentifier => 2,
                WriteAction::RoutineControl => 3,
                WriteAction::RequestDownload => 4,
                WriteAction::TransferData => 5,
                WriteAction::PinDrive => 6,
                WriteAction::ProgrammingVoltage => 7,
            };
            assert!(!seen[index], "{} listed twice", action.name());
            seen[index] = true;
        }
        assert!(seen.iter().all(|&s| s));
    }

    #[test]
    fn every_gated_action_is_write_class() {
        for action in WriteAction::ALL {
            assert_eq!(action.class(), ActionClass::Write, "{}", action.name());
        }
    }

    #[test]
    fn gated_actions_are_the_architecture_list() {
        let names: Vec<&str> = WriteAction::ALL
            .iter()
            .map(|action| action.name())
            .collect();
        assert_eq!(
            names,
            [
                "ecu_reset",
                "clear_dtcs",
                "write_data_by_identifier",
                "routine_control",
                "request_download",
                "transfer_data",
                "pin_drive",
                "programming_voltage",
            ]
        );
    }

    #[test]
    fn action_names_are_unique() {
        let mut names: Vec<&str> = WriteAction::ALL
            .iter()
            .map(|action| action.name())
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), WriteAction::ALL.len());
    }

    /// Reports whether `T: Clone` without a `compile_fail` doc-test. An inherent
    /// method exists only when `T: Clone`; otherwise method resolution falls back
    /// to the trait default. The crate has no doc-tests, so this is the guard.
    struct CloneProbe<T>(std::marker::PhantomData<T>);

    trait CloneFallback {
        fn is_clone(&self) -> bool {
            false
        }
    }

    impl<T> CloneFallback for CloneProbe<T> {}

    impl<T: Clone> CloneProbe<T> {
        fn is_clone(&self) -> bool {
            true
        }
    }

    #[test]
    fn clone_probe_detects_clone_on_a_known_clone_type() {
        // Positive control: the probe must report `true` for a Clone type, or the
        // negative assertion below proves nothing.
        assert!(CloneProbe::<u8>(std::marker::PhantomData).is_clone());
    }

    #[test]
    fn authorized_is_not_clone() {
        assert!(!CloneProbe::<Authorized<u8>>(std::marker::PhantomData).is_clone());
        assert!(!CloneProbe::<Authorized<WriteAuthorisation>>(std::marker::PhantomData).is_clone());
    }

    /// Same technique as `CloneProbe`, for `T: Default`.
    struct DefaultProbe<T>(std::marker::PhantomData<T>);

    trait DefaultFallback {
        fn has_default(&self) -> bool {
            false
        }
    }

    impl<T> DefaultFallback for DefaultProbe<T> {}

    impl<T: Default> DefaultProbe<T> {
        fn has_default(&self) -> bool {
            true
        }
    }

    #[test]
    fn default_probe_detects_default_on_a_known_default_type() {
        assert!(DefaultProbe::<u8>(std::marker::PhantomData).has_default());
    }

    #[test]
    fn authorized_has_no_default() {
        assert!(!DefaultProbe::<Authorized<u8>>(std::marker::PhantomData).has_default());
    }
}
