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

use crate::preflight::Compatibility;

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
/// `project` is the car's project code and `part_number` is the value the ECU
/// returned for its identification identifier. Both are trimmed before use, a
/// blank value counts as missing, and project codes ignore case. Part numbers
/// must match exactly.
pub fn assess_compatibility(
    project: Option<&str>,
    model: &EcuModel<'_>,
    part_number: Option<&str>,
) -> Compatibility {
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

    #[test]
    fn compatible_when_the_car_fits_and_the_part_is_a_known_variant() {
        assert_eq!(
            assess_compatibility(Some("T9"), &MODEL, Some("918583")),
            Compatibility::Compatible
        );
    }

    #[test]
    fn the_project_code_ignores_case_and_surrounding_spaces() {
        assert_eq!(
            assess_compatibility(Some(" p2 "), &MODEL, Some("917124")),
            Compatibility::Compatible
        );
    }

    #[test]
    fn a_car_the_ecu_model_does_not_fit_is_a_mismatch() {
        assert_eq!(
            assess_compatibility(Some("T7"), &MODEL, Some("917124")),
            Compatibility::Mismatch
        );
    }

    #[test]
    fn a_part_number_no_variant_lists_is_unknown_not_compatible() {
        assert_eq!(
            assess_compatibility(Some("T9"), &MODEL, Some("999999")),
            Compatibility::Unknown
        );
    }

    #[test]
    fn part_numbers_must_match_exactly() {
        assert_eq!(
            assess_compatibility(Some("T9"), &MODEL, Some("91712")),
            Compatibility::Unknown
        );
    }

    #[test]
    fn a_missing_or_blank_vehicle_is_unknown() {
        assert_eq!(
            assess_compatibility(None, &MODEL, Some("917124")),
            Compatibility::Unknown
        );
        assert_eq!(
            assess_compatibility(Some("   "), &MODEL, Some("917124")),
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
            assess_compatibility(Some("T9"), &MODEL, Some("")),
            Compatibility::Unknown
        );
    }

    #[test]
    fn a_known_part_alone_or_a_fitted_car_alone_is_never_compatible() {
        assert_eq!(
            assess_compatibility(None, &MODEL, Some("917124")),
            Compatibility::Unknown
        );
        assert_eq!(
            assess_compatibility(Some("T9"), &MODEL, None),
            Compatibility::Unknown
        );
    }
}
