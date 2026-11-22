//! Preflight for write actions (AD-5).
//!
//! `authorize_write` is the only place that creates an `Authorized<T>`. It runs
//! the checks in this order, and the first failure refuses the write:
//!
//! 1. An explicit vehicle is present and not blank.
//! 2. The ECU identity check passes. `Mismatch` always refuses. `Unknown`
//!    refuses unless `allow_unknown_identity` is set.
//! 3. The transport declares the capability a pin or voltage action needs.
//! 4. The user confirms through `Interaction`.
//!
//! Checks 1 to 3 run before `Interaction::confirm` is called, so a refusal there
//! never reaches the user as a question.

use crate::authorize::{Authorized, EcuAddress, VehicleSelection, WriteAction, WriteAuthorisation};
use crate::error::{CoreError, RefusalReason};
use crate::interaction::{ConfirmPrompt, Decision, Interaction};
use crate::transport::Capabilities;

/// The result of comparing the ECU identity the tester read with the vehicle
/// the user selected. The caller fills this in; preflight only consumes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compatibility {
    /// The ECU identity matches the expected identity for this vehicle.
    Compatible,
    /// No identity could be read, or no expected identity is known.
    Unknown,
    /// The ECU identity contradicts the selected vehicle.
    Mismatch,
}

/// Everything preflight needs for one write.
///
/// There is no `Default`. The vehicle is an `Option` only so that a missing
/// vehicle can be refused explicitly, never filled in.
#[derive(Debug, Clone)]
pub struct WriteRequest<'a> {
    pub action: WriteAction,
    /// The vehicle the user named. `None` refuses the write.
    pub vehicle: Option<VehicleSelection>,
    pub ecu: EcuAddress,
    pub capabilities: &'a Capabilities,
    pub compatibility: Compatibility,
    /// Explicit override that lets an `Unknown` identity proceed to confirmation.
    ///
    /// It is a separate argument from the confirmation, for two reasons. An
    /// unverified ECU needs its own deliberate opt-in, which `--yes` does not
    /// provide. And a yes at the prompt is not an answer to whether the ECU
    /// is the right one. This flag never overrides `Mismatch`, and it never
    /// skips the confirmation.
    pub allow_unknown_identity: bool,
}

/// Seals `Authorized` construction. The field is private to this module, so
/// only code in `preflight` can build a seal. `Authorized::grant` requires one.
#[derive(Debug)]
pub(crate) struct PreflightSeal(());

/// Runs preflight for one write and returns the token it earns.
///
/// Refusals other than an unsupported capability return `NotAuthorized`, with
/// a `RefusalReason` naming the check that stopped the request.
pub fn authorize_write(
    request: WriteRequest<'_>,
    interaction: &mut dyn Interaction,
) -> Result<Authorized<WriteAuthorisation>, CoreError> {
    let WriteRequest {
        action,
        vehicle,
        ecu,
        capabilities,
        compatibility,
        allow_unknown_identity,
    } = request;

    let vehicle = match vehicle {
        Some(vehicle) if !vehicle.label().trim().is_empty() => vehicle,
        _ => {
            return Err(CoreError::NotAuthorized {
                reason: RefusalReason::ExplicitVehicle,
            });
        }
    };

    let identity_note = match compatibility {
        Compatibility::Compatible => "ECU identity matches",
        Compatibility::Unknown if allow_unknown_identity => {
            "ECU identity not verified (override set)"
        }
        Compatibility::Unknown => {
            return Err(CoreError::NotAuthorized {
                reason: RefusalReason::IdentityUnknown,
            });
        }
        Compatibility::Mismatch => {
            return Err(CoreError::NotAuthorized {
                reason: RefusalReason::IdentityMismatch,
            });
        }
    };

    let undeclared = match action {
        WriteAction::PinDrive if !capabilities.pin_control => Some("pin control"),
        WriteAction::ProgrammingVoltage if !capabilities.programming_voltage => {
            Some("programming voltage")
        }
        _ => None,
    };
    if let Some(capability) = undeclared {
        return Err(CoreError::Unsupported { capability });
    }

    let prompt = ConfirmPrompt {
        action,
        vehicle: vehicle.clone(),
        ecu,
        summary: format!(
            "{} on ECU 0x{:X} for vehicle {}. {}.",
            action.name(),
            ecu.0,
            vehicle.label(),
            identity_note
        ),
    };
    match interaction.confirm(&prompt) {
        Decision::Confirm => {}
        Decision::Decline => {
            return Err(CoreError::NotAuthorized {
                reason: RefusalReason::ConfirmationDeclined,
            });
        }
    }

    Ok(Authorized::grant(
        PreflightSeal(()),
        WriteAuthorisation::new(action, vehicle, ecu),
        action,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interaction::{AutoConfirm, Decline, ScriptedInteraction};
    use crate::transport::{BitRates, BusCapability, BusKind, Framing};

    fn vin() -> Option<VehicleSelection> {
        Some(VehicleSelection::Vin("WVWZZZ1JZ3W000001".into()))
    }

    fn ecu() -> EcuAddress {
        EcuAddress(0x7E0)
    }

    fn plain_capabilities() -> Capabilities {
        Capabilities {
            buses: vec![BusCapability {
                kind: BusKind::IsoTp,
                framing: Framing::RawFrames,
                bitrates: BitRates::Fixed(&[500_000]),
            }],
            pin_control: false,
            programming_voltage: false,
        }
    }

    fn request<'a>(
        action: WriteAction,
        vehicle: Option<VehicleSelection>,
        capabilities: &'a Capabilities,
        compatibility: Compatibility,
        allow_unknown_identity: bool,
    ) -> WriteRequest<'a> {
        WriteRequest {
            action,
            vehicle,
            ecu: ecu(),
            capabilities,
            compatibility,
            allow_unknown_identity,
        }
    }

    #[test]
    fn valid_request_with_compatible_identity_and_confirmation_is_authorised() {
        let caps = plain_capabilities();
        let mut interaction = ScriptedInteraction::new([Decision::Confirm]);

        let token = authorize_write(
            request(
                WriteAction::EcuReset,
                vin(),
                &caps,
                Compatibility::Compatible,
                false,
            ),
            &mut interaction,
        )
        .expect("authorised");

        assert_eq!(token.action(), WriteAction::EcuReset);
        assert_eq!(token.value().action(), WriteAction::EcuReset);
        assert_eq!(token.value().ecu(), ecu());
        assert_eq!(
            token.value().vehicle(),
            &VehicleSelection::Vin("WVWZZZ1JZ3W000001".into())
        );
        assert_eq!(interaction.calls(), 1);
        let prompt = &interaction.prompts()[0];
        assert_eq!(prompt.action, WriteAction::EcuReset);
        assert!(prompt.summary.contains("ecu_reset"));
        assert!(prompt.summary.contains("0x7E0"));
        assert!(prompt.summary.contains("WVWZZZ1JZ3W000001"));
    }

    #[test]
    fn missing_vehicle_refuses_without_asking_the_interaction() {
        let caps = plain_capabilities();
        let mut interaction = ScriptedInteraction::new([Decision::Confirm]);

        let result = authorize_write(
            request(
                WriteAction::ClearDtcs,
                None,
                &caps,
                Compatibility::Compatible,
                false,
            ),
            &mut interaction,
        );

        assert_eq!(
            result.err(),
            Some(CoreError::NotAuthorized {
                reason: RefusalReason::ExplicitVehicle,
            })
        );
        assert_eq!(interaction.calls(), 0);
    }

    #[test]
    fn blank_vehicle_refuses_without_asking_the_interaction() {
        let caps = plain_capabilities();
        let mut interaction = ScriptedInteraction::new([Decision::Confirm]);

        let result = authorize_write(
            request(
                WriteAction::ClearDtcs,
                Some(VehicleSelection::Named("   ".into())),
                &caps,
                Compatibility::Compatible,
                false,
            ),
            &mut interaction,
        );

        assert_eq!(
            result.err(),
            Some(CoreError::NotAuthorized {
                reason: RefusalReason::ExplicitVehicle,
            })
        );
        assert_eq!(interaction.calls(), 0);
    }

    #[test]
    fn mismatch_identity_refuses_even_with_auto_confirm() {
        let caps = plain_capabilities();

        let result = authorize_write(
            request(
                WriteAction::EcuReset,
                vin(),
                &caps,
                Compatibility::Mismatch,
                false,
            ),
            &mut AutoConfirm,
        );

        assert_eq!(
            result.err(),
            Some(CoreError::NotAuthorized {
                reason: RefusalReason::IdentityMismatch,
            })
        );
    }

    #[test]
    fn mismatch_identity_is_not_overridden_by_the_unknown_override() {
        let caps = plain_capabilities();
        let mut interaction = ScriptedInteraction::new([Decision::Confirm]);

        let result = authorize_write(
            request(
                WriteAction::EcuReset,
                vin(),
                &caps,
                Compatibility::Mismatch,
                true,
            ),
            &mut interaction,
        );

        assert_eq!(
            result.err(),
            Some(CoreError::NotAuthorized {
                reason: RefusalReason::IdentityMismatch,
            })
        );
        assert_eq!(interaction.calls(), 0);
    }

    #[test]
    fn unknown_identity_refuses_without_the_override() {
        let caps = plain_capabilities();
        let mut interaction = ScriptedInteraction::new([Decision::Confirm]);

        let result = authorize_write(
            request(
                WriteAction::EcuReset,
                vin(),
                &caps,
                Compatibility::Unknown,
                false,
            ),
            &mut interaction,
        );

        assert_eq!(
            result.err(),
            Some(CoreError::NotAuthorized {
                reason: RefusalReason::IdentityUnknown,
            })
        );
        assert_eq!(interaction.calls(), 0);
    }

    #[test]
    fn unknown_identity_is_authorised_with_the_override() {
        let caps = plain_capabilities();
        let mut interaction = ScriptedInteraction::new([Decision::Confirm]);

        let token = authorize_write(
            request(
                WriteAction::EcuReset,
                vin(),
                &caps,
                Compatibility::Unknown,
                true,
            ),
            &mut interaction,
        )
        .expect("authorised with override");

        assert_eq!(token.action(), WriteAction::EcuReset);
        assert_eq!(interaction.calls(), 1);
        assert!(interaction.prompts()[0].summary.contains("not verified"));
    }

    #[test]
    fn override_does_not_skip_confirmation() {
        let caps = plain_capabilities();
        let mut interaction = ScriptedInteraction::new([Decision::Decline]);

        let result = authorize_write(
            request(
                WriteAction::EcuReset,
                vin(),
                &caps,
                Compatibility::Unknown,
                true,
            ),
            &mut interaction,
        );

        assert_eq!(
            result.err(),
            Some(CoreError::NotAuthorized {
                reason: RefusalReason::ConfirmationDeclined,
            })
        );
        assert_eq!(interaction.calls(), 1);
    }

    #[test]
    fn auto_confirm_answers_confirmation_for_a_compatible_identity() {
        let caps = plain_capabilities();

        let token = authorize_write(
            request(
                WriteAction::RoutineControl,
                vin(),
                &caps,
                Compatibility::Compatible,
                false,
            ),
            &mut AutoConfirm,
        )
        .expect("authorised");

        assert_eq!(token.action(), WriteAction::RoutineControl);
    }

    #[test]
    fn auto_confirm_does_not_change_an_identity_refusal() {
        let caps = plain_capabilities();

        let mismatch = authorize_write(
            request(
                WriteAction::RoutineControl,
                vin(),
                &caps,
                Compatibility::Mismatch,
                false,
            ),
            &mut AutoConfirm,
        );
        let unknown = authorize_write(
            request(
                WriteAction::RoutineControl,
                vin(),
                &caps,
                Compatibility::Unknown,
                false,
            ),
            &mut AutoConfirm,
        );

        assert_eq!(
            mismatch.err(),
            Some(CoreError::NotAuthorized {
                reason: RefusalReason::IdentityMismatch,
            })
        );
        assert_eq!(
            unknown.err(),
            Some(CoreError::NotAuthorized {
                reason: RefusalReason::IdentityUnknown,
            })
        );
    }

    #[test]
    fn pin_action_refuses_when_pin_control_is_not_declared() {
        let caps = plain_capabilities();
        assert!(!caps.pin_control);
        let mut interaction = ScriptedInteraction::new([Decision::Confirm]);

        let result = authorize_write(
            request(
                WriteAction::PinDrive,
                vin(),
                &caps,
                Compatibility::Compatible,
                false,
            ),
            &mut interaction,
        );

        assert_eq!(
            result.err(),
            Some(CoreError::Unsupported {
                capability: "pin control",
            })
        );
        assert_eq!(interaction.calls(), 0);
    }

    #[test]
    fn programming_voltage_action_refuses_when_programming_voltage_is_false() {
        let caps = plain_capabilities();
        assert!(!caps.programming_voltage);
        let mut interaction = ScriptedInteraction::new([Decision::Confirm]);

        let result = authorize_write(
            request(
                WriteAction::ProgrammingVoltage,
                vin(),
                &caps,
                Compatibility::Compatible,
                false,
            ),
            &mut interaction,
        );

        assert_eq!(
            result.err(),
            Some(CoreError::Unsupported {
                capability: "programming voltage",
            })
        );
        assert_eq!(interaction.calls(), 0);
    }

    #[test]
    fn pin_action_is_authorised_when_the_transport_declares_pin_control() {
        let caps = Capabilities {
            pin_control: true,
            ..plain_capabilities()
        };

        let token = authorize_write(
            request(
                WriteAction::PinDrive,
                vin(),
                &caps,
                Compatibility::Compatible,
                false,
            ),
            &mut AutoConfirm,
        )
        .expect("authorised");

        assert_eq!(token.action(), WriteAction::PinDrive);
    }

    #[test]
    fn decline_refuses() {
        let caps = plain_capabilities();

        let result = authorize_write(
            request(
                WriteAction::TransferData,
                vin(),
                &caps,
                Compatibility::Compatible,
                false,
            ),
            &mut Decline,
        );

        assert_eq!(
            result.err(),
            Some(CoreError::NotAuthorized {
                reason: RefusalReason::ConfirmationDeclined,
            })
        );
    }

    #[test]
    fn scripted_interaction_that_runs_out_declines() {
        let caps = plain_capabilities();
        let mut interaction = ScriptedInteraction::new([]);

        let result = authorize_write(
            request(
                WriteAction::RequestDownload,
                vin(),
                &caps,
                Compatibility::Compatible,
                false,
            ),
            &mut interaction,
        );

        assert_eq!(
            result.err(),
            Some(CoreError::NotAuthorized {
                reason: RefusalReason::ConfirmationDeclined,
            })
        );
        assert_eq!(interaction.calls(), 1);
    }

    fn refusal(reason: RefusalReason) -> Option<CoreError> {
        Some(CoreError::NotAuthorized { reason })
    }

    #[test]
    fn missing_vehicle_is_reported_before_identity_mismatch_and_unknown() {
        let caps = plain_capabilities();
        for compatibility in [Compatibility::Mismatch, Compatibility::Unknown] {
            let mut interaction = ScriptedInteraction::new([Decision::Confirm]);
            let result = authorize_write(
                request(WriteAction::EcuReset, None, &caps, compatibility, true),
                &mut interaction,
            );
            assert_eq!(result.err(), refusal(RefusalReason::ExplicitVehicle));
            assert_eq!(interaction.calls(), 0);
        }
    }

    #[test]
    fn empty_vin_selection_counts_as_a_missing_vehicle() {
        let caps = plain_capabilities();
        let mut interaction = ScriptedInteraction::new([Decision::Confirm]);
        let result = authorize_write(
            request(
                WriteAction::EcuReset,
                Some(VehicleSelection::Vin(String::new())),
                &caps,
                Compatibility::Compatible,
                false,
            ),
            &mut interaction,
        );
        assert_eq!(result.err(), refusal(RefusalReason::ExplicitVehicle));
        assert_eq!(interaction.calls(), 0);
    }

    #[test]
    fn identity_refusal_is_reported_before_a_missing_capability() {
        // PinDrive on a transport without pin control, with a bad identity: the
        // identity reason wins, and the user is never asked.
        let caps = plain_capabilities();
        for (compatibility, reason) in [
            (Compatibility::Mismatch, RefusalReason::IdentityMismatch),
            (Compatibility::Unknown, RefusalReason::IdentityUnknown),
        ] {
            let mut interaction = ScriptedInteraction::new([Decision::Confirm]);
            let result = authorize_write(
                request(WriteAction::PinDrive, vin(), &caps, compatibility, false),
                &mut interaction,
            );
            assert_eq!(result.err(), refusal(reason));
            assert_eq!(interaction.calls(), 0);
        }
    }

    #[test]
    fn mismatch_refuses_every_action_with_every_interaction() {
        let caps = Capabilities {
            pin_control: true,
            programming_voltage: true,
            ..plain_capabilities()
        };
        for action in WriteAction::ALL {
            for allow_unknown in [false, true] {
                let mut confirming = ScriptedInteraction::new([Decision::Confirm]);
                let result = authorize_write(
                    request(action, vin(), &caps, Compatibility::Mismatch, allow_unknown),
                    &mut confirming,
                );
                assert_eq!(
                    result.err(),
                    refusal(RefusalReason::IdentityMismatch),
                    "{}",
                    action.name()
                );
                assert_eq!(confirming.calls(), 0, "{}", action.name());
                let result = authorize_write(
                    request(action, vin(), &caps, Compatibility::Mismatch, allow_unknown),
                    &mut AutoConfirm,
                );
                assert_eq!(result.err(), refusal(RefusalReason::IdentityMismatch));
            }
        }
    }

    #[test]
    fn unknown_identity_refuses_every_action_without_the_override() {
        let caps = Capabilities {
            pin_control: true,
            programming_voltage: true,
            ..plain_capabilities()
        };
        for action in WriteAction::ALL {
            let result = authorize_write(
                request(action, vin(), &caps, Compatibility::Unknown, false),
                &mut AutoConfirm,
            );
            assert_eq!(
                result.err(),
                refusal(RefusalReason::IdentityUnknown),
                "{}",
                action.name()
            );
        }
    }

    #[test]
    fn declined_confirmation_refuses_every_action_for_every_passing_identity() {
        let caps = Capabilities {
            pin_control: true,
            programming_voltage: true,
            ..plain_capabilities()
        };
        for action in WriteAction::ALL {
            for (compatibility, allow_unknown) in [
                (Compatibility::Compatible, false),
                (Compatibility::Unknown, true),
            ] {
                let result = authorize_write(
                    request(action, vin(), &caps, compatibility, allow_unknown),
                    &mut Decline,
                );
                assert_eq!(
                    result.err(),
                    refusal(RefusalReason::ConfirmationDeclined),
                    "{}",
                    action.name()
                );
            }
        }
    }

    #[test]
    fn capability_refusal_happens_even_when_every_other_check_passes_and_user_would_confirm() {
        let caps = plain_capabilities();
        for action in [WriteAction::PinDrive, WriteAction::ProgrammingVoltage] {
            let mut interaction = ScriptedInteraction::new([Decision::Confirm]);
            let result = authorize_write(
                request(action, vin(), &caps, Compatibility::Compatible, false),
                &mut interaction,
            );
            assert!(matches!(result.err(), Some(CoreError::Unsupported { .. })));
            assert_eq!(interaction.calls(), 0);
        }
    }

    #[test]
    fn prompt_carries_the_named_vehicle_and_override_note() {
        let caps = plain_capabilities();
        let mut interaction = ScriptedInteraction::new([Decision::Confirm]);
        authorize_write(
            request(
                WriteAction::ClearDtcs,
                Some(VehicleSelection::Named("Golf Mk4 test car".into())),
                &caps,
                Compatibility::Unknown,
                true,
            ),
            &mut interaction,
        )
        .expect("authorised with override");
        let prompt = &interaction.prompts()[0];
        assert_eq!(
            prompt.vehicle,
            VehicleSelection::Named("Golf Mk4 test car".into())
        );
        assert!(prompt.summary.contains("Golf Mk4 test car"));
        assert!(prompt.summary.contains("not verified"));
    }

    #[test]
    fn every_gated_action_needs_confirmation_when_identity_is_compatible() {
        let caps = Capabilities {
            pin_control: true,
            programming_voltage: true,
            ..plain_capabilities()
        };
        for action in WriteAction::ALL {
            let mut interaction = ScriptedInteraction::new([Decision::Decline]);
            let result = authorize_write(
                request(action, vin(), &caps, Compatibility::Compatible, false),
                &mut interaction,
            );
            assert_eq!(
                result.err(),
                Some(CoreError::NotAuthorized {
                    reason: RefusalReason::ConfirmationDeclined,
                }),
                "{}",
                action.name()
            );
            assert_eq!(interaction.calls(), 1, "{}", action.name());
        }
    }
}
