// SPDX-License-Identifier: GPL-3.0-only
//! Preflight for write actions (AD-5).
//!
//! `authorize_write` is the only place that creates an `Authorized<T>`. It runs
//! the checks in this order, and the first failure refuses the write:
//!
//! 1. An explicit vehicle is present and not blank.
//! 2. The identity was read from the ECU the write targets. A `ReadIdentity`
//!    whose ECU differs from the request's ECU refuses with `IdentityEcuMismatch`.
//! 3. The ECU identity check passes. `Mismatch` always refuses. `Unknown`
//!    refuses unless `allow_unknown_identity` is set. A `Compatible` claim with
//!    no `ReadIdentity` behind it counts as `Unknown`, because nothing was read.
//! 4. The transport declares the capability a pin or voltage action needs.
//! 5. The user confirms through `Interaction`.
//!
//! Checks 1 to 4 run before `Interaction::confirm` is called, so a refusal there
//! never reaches the user as a question.
//!
//! The token records the session the request named. A write function calls
//! `WriteAuthorisation::check` with its own session, ECU, and action before it
//! sends anything, so a token cannot be spent on another session, another ECU,
//! another action, or after its session closed. Spending it consumes it.

use crate::authorize::{Authorized, EcuAddress, VehicleSelection, WriteAction, WriteAuthorisation};
use crate::error::{CoreError, RefusalReason};
use crate::identity::ReadIdentity;
use crate::interaction::{ConfirmPrompt, Decision, Interaction};
use crate::session::SessionId;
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
    /// The session the write will run in. The token is bound to it.
    pub session: SessionId,
    /// The identity read from an ECU, if any read succeeded. Its ECU must be
    /// `ecu`. `Compatible` without a read is treated as `Unknown`.
    pub read_identity: Option<ReadIdentity>,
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
        session,
        read_identity,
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

    // An identity read from another ECU says nothing about this one.
    if read_identity.as_ref().is_some_and(|read| read.ecu() != ecu) {
        return Err(CoreError::NotAuthorized {
            reason: RefusalReason::IdentityEcuMismatch,
        });
    }

    // `Compatible` is only believable when a read backs it.
    let compatibility = match (compatibility, &read_identity) {
        (Compatibility::Compatible, None) => Compatibility::Unknown,
        (other, _) => other,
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
        WriteAuthorisation::new(action, vehicle, ecu, session),
        action,
    ))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::interaction::{AutoConfirm, Decline, ScriptedInteraction};
    use crate::session::test_support::open_fake_session;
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
            session: SessionId::for_test(1),
            // A read from the target ECU, so `Compatible` is backed by a read.
            read_identity: Some(ReadIdentity::new(ecu(), "917124")),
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

    #[test]
    fn identity_read_from_another_ecu_refuses_without_asking_the_interaction() {
        let caps = plain_capabilities();
        for action in WriteAction::ALL {
            let mut interaction = ScriptedInteraction::new([Decision::Confirm]);
            let result = authorize_write(
                WriteRequest {
                    read_identity: Some(ReadIdentity::new(EcuAddress(0x7E1), "917124")),
                    ..request(action, vin(), &caps, Compatibility::Compatible, true)
                },
                &mut interaction,
            );
            assert_eq!(
                result.err(),
                refusal(RefusalReason::IdentityEcuMismatch),
                "{}",
                action.name()
            );
            assert_eq!(interaction.calls(), 0, "{}", action.name());
        }
    }

    #[test]
    fn identity_ecu_mismatch_is_not_changed_by_auto_confirm() {
        let caps = plain_capabilities();
        let result = authorize_write(
            WriteRequest {
                read_identity: Some(ReadIdentity::new(EcuAddress(0x7E1), "917124")),
                ..request(
                    WriteAction::EcuReset,
                    vin(),
                    &caps,
                    Compatibility::Compatible,
                    false,
                )
            },
            &mut AutoConfirm,
        );
        assert_eq!(result.err(), refusal(RefusalReason::IdentityEcuMismatch));
    }

    #[test]
    fn ecu_mismatch_is_reported_after_a_missing_vehicle_and_before_the_identity_verdict() {
        let caps = plain_capabilities();
        let other_ecu = Some(ReadIdentity::new(EcuAddress(0x7E1), "917124"));

        let no_vehicle = authorize_write(
            WriteRequest {
                read_identity: other_ecu.clone(),
                ..request(
                    WriteAction::EcuReset,
                    None,
                    &caps,
                    Compatibility::Compatible,
                    false,
                )
            },
            &mut AutoConfirm,
        );
        assert_eq!(no_vehicle.err(), refusal(RefusalReason::ExplicitVehicle));

        for compatibility in [Compatibility::Mismatch, Compatibility::Unknown] {
            let result = authorize_write(
                WriteRequest {
                    read_identity: other_ecu.clone(),
                    ..request(WriteAction::EcuReset, vin(), &caps, compatibility, false)
                },
                &mut AutoConfirm,
            );
            assert_eq!(result.err(), refusal(RefusalReason::IdentityEcuMismatch));
        }
    }

    #[test]
    fn compatible_without_a_read_counts_as_unknown() {
        let caps = plain_capabilities();
        let no_read = |allow_unknown_identity| WriteRequest {
            read_identity: None,
            ..request(
                WriteAction::EcuReset,
                vin(),
                &caps,
                Compatibility::Compatible,
                allow_unknown_identity,
            )
        };

        let refused = authorize_write(no_read(false), &mut AutoConfirm);
        assert_eq!(refused.err(), refusal(RefusalReason::IdentityUnknown));

        // With the explicit override it goes on to confirmation like any
        // unverified identity, and the prompt says so.
        let mut interaction = ScriptedInteraction::new([Decision::Confirm]);
        authorize_write(no_read(true), &mut interaction).expect("authorised with override");
        assert!(interaction.prompts()[0].summary.contains("not verified"));
    }

    #[test]
    fn auto_confirm_with_unknown_identity_and_no_override_is_refused_for_every_action() {
        // Regression guard for `--yes`: it answers the confirmation only.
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
            assert!(result.is_err(), "{}", action.name());
        }
    }

    /// Reusable harness for write functions that take an
    /// `Authorized<WriteAuthorisation>`: a declining `Interaction` must produce
    /// `Err` and no token, so `write` is never reached.
    fn assert_decline_yields_no_token(write: impl FnOnce(Authorized<WriteAuthorisation>)) {
        let caps = plain_capabilities();
        let result = authorize_write(
            request(
                WriteAction::EcuReset,
                vin(),
                &caps,
                Compatibility::Compatible,
                false,
            ),
            &mut Decline,
        );
        match result {
            Ok(token) => {
                write(token);
                panic!("a declined confirmation produced a token");
            }
            Err(error) => assert_eq!(Some(error), refusal(RefusalReason::ConfirmationDeclined)),
        }
    }

    #[test]
    fn a_write_function_is_not_reached_when_the_user_declines() {
        let reached = Cell::new(false);
        assert_decline_yields_no_token(|_token| reached.set(true));
        assert!(!reached.get());
    }

    fn token_for(session: SessionId, action: WriteAction) -> Authorized<WriteAuthorisation> {
        let caps = plain_capabilities();
        authorize_write(
            WriteRequest {
                session,
                ..request(action, vin(), &caps, Compatibility::Compatible, false)
            },
            &mut AutoConfirm,
        )
        .expect("authorised")
    }

    #[test]
    fn the_token_records_the_session_and_passes_check_for_the_same_session_ecu_and_action() {
        let session = open_fake_session();
        let token = token_for(session.id(), WriteAction::EcuReset);
        assert_eq!(token.value().session(), session.id());
        assert_eq!(
            token.value().check(&session, ecu(), WriteAction::EcuReset),
            Ok(())
        );
    }

    #[test]
    fn check_refuses_a_different_session() {
        let session = open_fake_session();
        let other = open_fake_session();
        assert_ne!(session.id(), other.id());
        let token = token_for(session.id(), WriteAction::EcuReset);
        assert_eq!(
            token.value().check(&other, ecu(), WriteAction::EcuReset),
            Err(CoreError::NotAuthorized {
                reason: RefusalReason::TokenMismatch,
            })
        );
    }

    #[test]
    fn check_refuses_a_different_ecu() {
        let session = open_fake_session();
        let token = token_for(session.id(), WriteAction::EcuReset);
        assert_eq!(
            token
                .value()
                .check(&session, EcuAddress(0x7E1), WriteAction::EcuReset),
            Err(CoreError::NotAuthorized {
                reason: RefusalReason::TokenMismatch,
            })
        );
    }

    #[test]
    fn check_refuses_a_different_action() {
        let session = open_fake_session();
        let token = token_for(session.id(), WriteAction::EcuReset);
        assert_eq!(
            token.value().check(&session, ecu(), WriteAction::ClearDtcs),
            Err(CoreError::NotAuthorized {
                reason: RefusalReason::TokenMismatch,
            })
        );
    }

    #[test]
    fn check_refuses_a_token_after_its_session_is_closed() {
        let mut session = open_fake_session();
        let token = token_for(session.id(), WriteAction::EcuReset);
        session.close();
        assert_eq!(
            token.value().check(&session, ecu(), WriteAction::EcuReset),
            Err(CoreError::SessionClosed)
        );
    }

    #[test]
    fn into_value_moves_the_authorisation_out_of_the_token() {
        // `into_value` takes the token by value, so using `token` afterwards does
        // not compile. That is the one-shot property; this test shows the move.
        let token = token_for(SessionId::for_test(1), WriteAction::ClearDtcs);
        let authorisation: WriteAuthorisation = token.into_value();
        assert_eq!(authorisation.action(), WriteAction::ClearDtcs);
        assert_eq!(authorisation.ecu(), ecu());
    }

    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read source directory") {
            let path = entry.expect("directory entry").path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                out.push(path);
            }
        }
    }

    /// Files under `dir` that contain `needle`, as paths relative to `base` with
    /// forward slashes.
    fn files_containing(base: &Path, dir: &Path, needle: &str) -> Vec<String> {
        let mut files = Vec::new();
        rust_files(dir, &mut files);
        let mut hits: Vec<String> = files
            .iter()
            .filter(|path| {
                std::fs::read_to_string(path)
                    .expect("read source file")
                    .contains(needle)
            })
            .map(|path| {
                path.strip_prefix(base)
                    .expect("path under base")
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        hits.sort();
        hits
    }

    #[test]
    fn the_seal_constructor_appears_only_in_preflight() {
        // The needle is built with `concat!` so this file's own text does not
        // contain it outside the real constructor. The language already makes the
        // seal field private to this module; this guard catches a change that
        // widens its visibility and then uses it elsewhere.
        let needle = concat!("PreflightSeal", "(");
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        assert_eq!(
            files_containing(&src, &src, needle),
            ["preflight.rs".to_string()]
        );
    }

    #[test]
    fn authorized_grant_is_called_only_from_authorize_and_preflight() {
        // `Authorized::grant` is `pub(crate)` and needs the seal. This guard
        // checks every crate, so a second token factory cannot appear unnoticed.
        let needle = concat!("Authorized::grant", "(");
        let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates directory")
            .to_path_buf();
        let mut hits = Vec::new();
        for entry in std::fs::read_dir(&crates).expect("read crates directory") {
            let src = entry.expect("crate entry").path().join("src");
            if src.is_dir() {
                hits.extend(files_containing(&crates, &src, needle));
            }
        }
        hits.sort();
        assert_eq!(hits, ["core/src/authorize.rs", "core/src/preflight.rs"]);
    }
}
