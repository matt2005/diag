// SPDX-License-Identifier: GPL-3.0-only
//! ECU identity for write preflight (AD-5, Phase 7).
//!
//! The layout follows PSA-RE's `ecu.yml` files, without their data: an ECU model
//! fits a set of cars, identified by project code, and each of its software
//! variants lists the part numbers the ECU returns in its identification reply.
//! This module holds the rule only. The caller supplies the records, and nothing
//! here is vehicle data.
//!
//! `Compatible` needs both checks to pass: the selected car fits the ECU model,
//! and the part number the ECU returned is a known part of one of its variants.
//! A VIN alone or a part number alone is never `Compatible`. A missing input is
//! `Unknown`, which refuses a write unless the caller gives the unknown-identity
//! override. A car the ECU model does not fit is `Mismatch`, which always refuses.

use crate::authorize::EcuAddress;
use crate::preflight::Compatibility;

/// The part number one ECU returned for its identification identifier.
///
/// The value is meant to come from an ECU reply, together with the address of
/// the ECU that sent it. Write preflight takes one of these instead of a bare
/// string, and refuses it when `ecu` is not the ECU the write targets, so an
/// identity read from one ECU cannot vouch for another. The type cannot prove
/// that the caller really read it; the services layer is the only place that
/// should build one from a live reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadIdentity {
    ecu: EcuAddress,
    part: String,
}

impl ReadIdentity {
    pub fn new(ecu: EcuAddress, part: impl Into<String>) -> Self {
        Self {
            ecu,
            part: part.into(),
        }
    }

    /// The ECU the reply came from.
    pub fn ecu(&self) -> EcuAddress {
        self.ecu
    }

    /// The part number exactly as the ECU returned it.
    pub fn part(&self) -> &str {
        &self.part
    }
}

/// One software variant of an ECU model and the part numbers its reply can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EcuVariant<'a> {
    pub name: &'a str,
    pub parts: &'a [&'a str],
}

/// An ECU model and the cars it is fitted to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EcuModel<'a> {
    pub name: &'a str,
    /// Project codes of the cars this ECU model is fitted to.
    pub cars: &'a [&'a str],
    pub variants: &'a [EcuVariant<'a>],
}

/// Compares the car the user selected with the ECU the tester read.
///
/// `project` is the car's project code and `read` is what the ECU returned for
/// its identification identifier, or `None` when no read succeeded. Both are
/// trimmed before use, a blank value counts as missing, and project codes ignore
/// case. Part numbers must match exactly.
///
/// A part number that is one character repeated, such as `9999999999999999`, is
/// a placeholder and counts as missing, so it is `Unknown` and never
/// `Compatible`. This function does not compare `read.ecu()` with a write
/// target; preflight does that.
pub fn assess_compatibility(
    project: Option<&str>,
    model: &EcuModel<'_>,
    read: Option<&ReadIdentity>,
) -> Compatibility {
    let part_number = read.map(ReadIdentity::part).filter(|p| !is_placeholder(p));
    let (Some(project), Some(part)) = (normalised(project), normalised(part_number)) else {
        return Compatibility::Unknown;
    };
    if !model
        .cars
        .iter()
        .any(|car| car.eq_ignore_ascii_case(project))
    {
        return Compatibility::Mismatch;
    }
    let known = model
        .variants
        .iter()
        .any(|variant| variant.parts.contains(&part));
    if known {
        Compatibility::Compatible
    } else {
        Compatibility::Unknown
    }
}

/// True for a value of two or more characters that are all the same, which is
/// what an unprogrammed or filler identification field looks like. The value is
/// trimmed first so padding does not hide it.
fn is_placeholder(value: &str) -> bool {
    let trimmed = value.trim();
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    trimmed.chars().count() > 1 && chars.all(|c| c == first)
}

fn normalised(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: EcuVariant<'static> = EcuVariant {
        name: "V1",
        parts: &["917124"],
    };
    const SECOND: EcuVariant<'static> = EcuVariant {
        name: "V2",
        parts: &["918582", "918583"],
    };
    const VARIANTS: &[EcuVariant<'static>] = &[FIRST, SECOND];
    const MODEL: EcuModel<'static> = EcuModel {
        name: "TEST-ECU",
        cars: &["P2", "T9"],
        variants: VARIANTS,
    };

    fn read(part: &str) -> ReadIdentity {
        ReadIdentity::new(EcuAddress(0x7E0), part)
    }

    #[test]
    fn read_identity_keeps_the_ecu_and_the_part_it_was_built_from() {
        let identity = ReadIdentity::new(EcuAddress(0x7E0), "917124");
        assert_eq!(identity.ecu(), EcuAddress(0x7E0));
        assert_eq!(identity.part(), "917124");
    }

    #[test]
    fn a_repeated_character_part_number_is_unknown_even_when_a_variant_lists_it() {
        const PLACEHOLDER: EcuVariant<'static> = EcuVariant {
            name: "V0",
            parts: &["9999999999999999"],
        };
        const VARIANTS_WITH_PLACEHOLDER: &[EcuVariant<'static>] = &[PLACEHOLDER];
        const PLACEHOLDER_MODEL: EcuModel<'static> = EcuModel {
            name: "TEST-ECU",
            cars: &["T9"],
            variants: VARIANTS_WITH_PLACEHOLDER,
        };
        for part in ["9999999999999999", " 0000 ", "FF"] {
            assert_eq!(
                assess_compatibility(Some("T9"), &PLACEHOLDER_MODEL, Some(&read(part))),
                Compatibility::Unknown,
                "{part}"
            );
        }
    }

    #[test]
    fn a_single_character_or_mixed_part_number_is_not_a_placeholder() {
        assert!(!is_placeholder("9"));
        assert!(!is_placeholder(""));
        assert!(!is_placeholder("99989"));
        assert!(is_placeholder("99"));
    }

    #[test]
    fn compatible_when_the_car_fits_and_the_part_is_a_known_variant() {
        assert_eq!(
            assess_compatibility(Some("T9"), &MODEL, Some(&read("918583"))),
            Compatibility::Compatible
        );
    }

    #[test]
    fn the_project_code_ignores_case_and_surrounding_spaces() {
        assert_eq!(
            assess_compatibility(Some(" p2 "), &MODEL, Some(&read("917124"))),
            Compatibility::Compatible
        );
    }

    #[test]
    fn a_car_the_ecu_model_does_not_fit_is_a_mismatch() {
        assert_eq!(
            assess_compatibility(Some("T7"), &MODEL, Some(&read("917124"))),
            Compatibility::Mismatch
        );
    }

    #[test]
    fn a_part_number_no_variant_lists_is_unknown_not_compatible() {
        assert_eq!(
            assess_compatibility(Some("T9"), &MODEL, Some(&read("918584"))),
            Compatibility::Unknown
        );
    }

    #[test]
    fn part_numbers_must_match_exactly() {
        assert_eq!(
            assess_compatibility(Some("T9"), &MODEL, Some(&read("91712"))),
            Compatibility::Unknown
        );
    }

    #[test]
    fn a_missing_or_blank_vehicle_is_unknown() {
        assert_eq!(
            assess_compatibility(None, &MODEL, Some(&read("917124"))),
            Compatibility::Unknown
        );
        assert_eq!(
            assess_compatibility(Some("   "), &MODEL, Some(&read("917124"))),
            Compatibility::Unknown
        );
    }

    #[test]
    fn a_missing_or_blank_part_number_is_unknown() {
        assert_eq!(
            assess_compatibility(Some("T9"), &MODEL, None),
            Compatibility::Unknown
        );
        assert_eq!(
            assess_compatibility(Some("T9"), &MODEL, Some(&read(""))),
            Compatibility::Unknown
        );
    }

    #[test]
    fn a_known_part_alone_or_a_fitted_car_alone_is_never_compatible() {
        assert_eq!(
            assess_compatibility(None, &MODEL, Some(&read("917124"))),
            Compatibility::Unknown
        );
        assert_eq!(
            assess_compatibility(Some("T9"), &MODEL, None),
            Compatibility::Unknown
        );
    }
}
