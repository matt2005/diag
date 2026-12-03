// SPDX-License-Identifier: GPL-3.0-only
use opencardev_commands::Failure;
use serde::Serialize;

/// What went wrong, as the webview branches on it. The wording is in `GuiError::text`, written
/// here in Rust, so the frontend prints it and words nothing itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The form input was rejected (the shared parsers' text).
    Usage,
    /// The platform or the driver cannot do what was asked.
    Unsupported,
    /// The user did not confirm; nothing was sent.
    Declined,
    /// Another operation holds the adapter.
    Busy,
    /// The plan id is unknown, already used or discarded.
    PlanUnknown,
    /// The plan was made too long ago to run.
    PlanExpired,
    /// The plan no longer matches the adapter: make a new one.
    PlanStale,
    /// The adapter, the driver or the bus failed.
    Operation,
}

/// A typed failure returned to the webview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GuiError {
    pub kind: ErrorKind,
    pub text: String,
}

impl GuiError {
    pub fn new(kind: ErrorKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }

    pub fn busy() -> Self {
        Self::new(
            ErrorKind::Busy,
            "another operation is using the adapter; wait for it to finish",
        )
    }

    pub fn plan_unknown() -> Self {
        Self::new(
            ErrorKind::PlanUnknown,
            "that plan is unknown, was already used or was discarded; make a new one",
        )
    }

    pub fn plan_expired() -> Self {
        Self::new(
            ErrorKind::PlanExpired,
            "that plan has expired; make a new one",
        )
    }

    pub fn plan_stale(reason: &str) -> Self {
        Self::new(
            ErrorKind::PlanStale,
            format!("the plan no longer applies ({reason}); make a new one"),
        )
    }

    /// The worker thread panicked while running a job. The adapter was released with it.
    pub fn job_panicked() -> Self {
        Self::new(
            ErrorKind::Operation,
            "the operation stopped unexpectedly; the adapter was released",
        )
    }
}

impl From<Failure> for GuiError {
    fn from(failure: Failure) -> Self {
        let kind = match &failure {
            Failure::Usage(_) => ErrorKind::Usage,
            Failure::Unsupported(_) => ErrorKind::Unsupported,
            Failure::Declined => ErrorKind::Declined,
            Failure::Operation(_) => ErrorKind::Operation,
        };
        Self::new(kind, failure.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_keeps_its_kind_and_its_shared_text() {
        let cases = [
            (Failure::Usage("bad".into()), ErrorKind::Usage, "bad"),
            (
                Failure::Unsupported("no".into()),
                ErrorKind::Unsupported,
                "no",
            ),
            (
                Failure::Declined,
                ErrorKind::Declined,
                "not confirmed; nothing was sent",
            ),
            (Failure::Operation("x".into()), ErrorKind::Operation, "x"),
        ];
        for (failure, kind, text) in cases {
            let error = GuiError::from(failure);
            assert_eq!((error.kind, error.text.as_str()), (kind, text));
        }
    }

    #[test]
    fn the_webview_sees_a_snake_case_kind_and_the_text() {
        let json = serde_json::to_string(&GuiError::busy()).expect("json");
        assert_eq!(
            json,
            r#"{"kind":"busy","text":"another operation is using the adapter; wait for it to finish"}"#
        );
        let json = serde_json::to_string(&GuiError::plan_expired()).expect("json");
        assert!(json.starts_with(r#"{"kind":"plan_expired""#), "{json}");
    }
}
