// SPDX-License-Identifier: GPL-3.0-only
//! The port through which preflight asks the user to confirm a write (AD-5).
//!
//! `Interaction` answers one question: does the user confirm this described
//! action? Identity and compatibility are not questions for this port. Preflight
//! decides them from the vehicle selection, the ECU identity, and the explicit
//! override before it calls `confirm`. A frontend therefore cannot approve a
//! mismatched or unknown identity by answering a prompt.

use std::collections::VecDeque;

use crate::authorize::{EcuAddress, VehicleSelection, WriteAction};

/// What the user is asked to confirm. Preflight builds it after every identity
/// and capability check has passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmPrompt {
    pub action: WriteAction,
    pub vehicle: VehicleSelection,
    pub ecu: EcuAddress,
    /// Human-readable description for the frontend to show.
    pub summary: String,
}

/// The answer to a confirmation prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Confirm,
    Decline,
}

/// Asks a human, or a stand-in for one, to confirm a described write.
pub trait Interaction {
    fn confirm(&mut self, prompt: &ConfirmPrompt) -> Decision;
}

/// Declines every prompt. Used by a frontend that cannot ask the user.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Decline;

impl Interaction for Decline {
    fn confirm(&mut self, _prompt: &ConfirmPrompt) -> Decision {
        Decision::Decline
    }
}

/// Confirms every prompt. This is what `--yes` maps to.
///
/// It answers the confirmation question and nothing else. It never approves a
/// `Mismatch` or `Unknown` identity, and it never supplies a vehicle, because
/// preflight refuses those before `confirm` is called. The unknown-identity
/// override is a separate argument to preflight, not an answer given here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AutoConfirm;

impl Interaction for AutoConfirm {
    fn confirm(&mut self, _prompt: &ConfirmPrompt) -> Decision {
        Decision::Confirm
    }
}

/// Plays back a fixed list of decisions and records each prompt it receives.
///
/// Once the list runs out it declines, so a test that expects more prompts than
/// it scripted fails closed.
#[derive(Debug, Default)]
pub struct ScriptedInteraction {
    script: VecDeque<Decision>,
    prompts: Vec<ConfirmPrompt>,
}

impl ScriptedInteraction {
    pub fn new(script: impl IntoIterator<Item = Decision>) -> Self {
        Self {
            script: script.into_iter().collect(),
            prompts: Vec::new(),
        }
    }

    /// Every prompt received, in order.
    pub fn prompts(&self) -> &[ConfirmPrompt] {
        &self.prompts
    }

    /// How many times `confirm` was called.
    pub fn calls(&self) -> usize {
        self.prompts.len()
    }
}

impl Interaction for ScriptedInteraction {
    fn confirm(&mut self, prompt: &ConfirmPrompt) -> Decision {
        self.prompts.push(prompt.clone());
        self.script.pop_front().unwrap_or(Decision::Decline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt() -> ConfirmPrompt {
        ConfirmPrompt {
            action: WriteAction::EcuReset,
            vehicle: VehicleSelection::Vin("WVWZZZ1JZ3W000001".into()),
            ecu: EcuAddress(0x7E0),
            summary: "ecu_reset".into(),
        }
    }

    #[test]
    fn decline_always_refuses() {
        let mut interaction = Decline;
        for _ in 0..3 {
            assert_eq!(interaction.confirm(&prompt()), Decision::Decline);
        }
    }

    #[test]
    fn auto_confirm_always_accepts() {
        let mut interaction = AutoConfirm;
        for _ in 0..3 {
            assert_eq!(interaction.confirm(&prompt()), Decision::Confirm);
        }
    }

    #[test]
    fn scripted_interaction_plays_answers_in_order_then_refuses() {
        let mut interaction =
            ScriptedInteraction::new([Decision::Confirm, Decision::Decline, Decision::Confirm]);
        let answers: Vec<Decision> = (0..5).map(|_| interaction.confirm(&prompt())).collect();
        assert_eq!(
            answers,
            [
                Decision::Confirm,
                Decision::Decline,
                Decision::Confirm,
                Decision::Decline,
                Decision::Decline,
            ]
        );
    }

    #[test]
    fn scripted_interaction_records_every_prompt_including_after_exhaustion() {
        let mut interaction = ScriptedInteraction::new([Decision::Confirm]);
        assert_eq!(interaction.calls(), 0);
        interaction.confirm(&prompt());
        interaction.confirm(&prompt());
        assert_eq!(interaction.calls(), 2);
        assert_eq!(interaction.prompts(), [prompt(), prompt()]);
    }

    #[test]
    fn empty_script_refuses_the_first_prompt() {
        let mut interaction = ScriptedInteraction::new([]);
        assert_eq!(interaction.confirm(&prompt()), Decision::Decline);
    }
}
