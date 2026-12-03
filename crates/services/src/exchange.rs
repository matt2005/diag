// SPDX-License-Identifier: GPL-3.0-only
//! The request and response exchange that UDS, KWP2000 and OBD share.
//!
//! A positive response repeats the service identifier with `0x40` added. A negative
//! response is `0x7F`, the refused service, and a response code (ISO 14229-1 §7.5).
//! Response-pending (`0x78`) extends the wait and does not end the exchange.
//! Messages that answer some other request are ignored, because a shared bus carries
//! other traffic.

use std::time::{Duration, Instant};

use opencardev_core::CoreError;
use opencardev_link::MessageLink;

/// The first byte of a negative response.
pub const NEGATIVE_RESPONSE: u8 = 0x7F;
/// TesterPresent. UDS and KWP2000 share the identifier.
pub const SID_TESTER_PRESENT: u8 = 0x3E;
/// The negative response code that asks the tester to keep waiting.
pub const RESPONSE_PENDING: u8 = 0x78;

/// The waits that bound an exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// How long to wait for the first response (P2).
    pub p2: Duration,
    /// How long to wait again after a response-pending reply (P2*).
    pub p2_star: Duration,
    /// Response-pending replies accepted before the exchange times out.
    pub max_pending: u32,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            p2: Duration::from_millis(1000),
            p2_star: Duration::from_millis(5000),
            max_pending: 10,
        }
    }
}

/// What one received message means for a request to `service`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Classified {
    /// `service + 0x40`: the whole message is the reply.
    Positive,
    /// `7F service 78`: the ECU asks the tester to keep waiting.
    Pending,
    /// `7F service code` with `code != 0x78`.
    Negative(u8),
    /// `7F service` with no code byte.
    NegativeWithoutCode,
    /// Anything else: traffic for some other request, or another mode.
    Other,
}

/// Labels one received message for a request to `service`. Pure: the request-specific
/// echo (the PID or data identifier) is not checked here, the caller does that.
pub(crate) fn classify_reply(service: u8, reply: &[u8]) -> Classified {
    match reply.first() {
        Some(&NEGATIVE_RESPONSE) if reply.get(1) == Some(&service) => match reply.get(2) {
            None => Classified::NegativeWithoutCode,
            Some(&RESPONSE_PENDING) => Classified::Pending,
            Some(&code) => Classified::Negative(code),
        },
        Some(&first) if first == service.wrapping_add(0x40) => Classified::Positive,
        _ => Classified::Other,
    }
}

/// Sends `request` and returns the positive response, which is the complete reply
/// message including its service byte.
pub fn exchange(
    link: &mut dyn MessageLink,
    request: &[u8],
    timing: Timing,
) -> Result<Vec<u8>, CoreError> {
    let service = *request.first().ok_or(CoreError::InvalidArgument {
        what: "empty request",
    })?;
    link.send(request)?;
    receive_response(link, service, timing)
}

/// Waits for the positive response to `service` without sending anything, and returns
/// the complete reply message. One deadline of `p2` bounds the wait; a response-pending
/// reply is counted and moves the deadline to `p2_star`. Unrelated traffic does not
/// extend the deadline.
pub(crate) fn receive_response(
    link: &mut dyn MessageLink,
    service: u8,
    timing: Timing,
) -> Result<Vec<u8>, CoreError> {
    let mut deadline = Instant::now() + timing.p2;
    let mut pending = 0;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Some(reply) = link.receive(remaining)? else {
            return Err(CoreError::Timeout);
        };
        match classify_reply(service, &reply) {
            Classified::Positive => return Ok(reply),
            Classified::Pending => {
                pending += 1;
                if pending > timing.max_pending {
                    return Err(CoreError::Timeout);
                }
                deadline = Instant::now() + timing.p2_star;
            }
            Classified::Negative(code) => {
                return Err(CoreError::NegativeResponse { service, code });
            }
            Classified::NegativeWithoutCode => {
                return Err(CoreError::Protocol {
                    what: "negative response without a code",
                });
            }
            // Traffic for some other request on this bus. Keep waiting for ours.
            Classified::Other => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::collections::VecDeque;
    use std::time::Duration;

    use opencardev_core::CoreError;
    use opencardev_link::MessageLink;

    /// A link that answers from a script and records what was sent.
    #[derive(Default)]
    pub struct ScriptedLink {
        pub sent: Vec<Vec<u8>>,
        pub replies: VecDeque<Vec<u8>>,
    }

    impl ScriptedLink {
        pub fn with_replies(replies: &[&[u8]]) -> Self {
            Self {
                sent: Vec::new(),
                replies: replies.iter().map(|reply| reply.to_vec()).collect(),
            }
        }
    }

    impl MessageLink for ScriptedLink {
        fn send(&mut self, payload: &[u8]) -> Result<(), CoreError> {
            self.sent.push(payload.to_vec());
            Ok(())
        }

        fn receive(&mut self, _timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
            Ok(self.replies.pop_front())
        }
    }

    /// A link that records the timeout of every `receive`, which `ScriptedLink` ignores.
    /// It answers from a script, then reports silence, or, with `unrelated_forever`,
    /// keeps delivering unrelated traffic until the timeout it is given is zero.
    #[derive(Default)]
    pub struct RecordingLink {
        pub replies: VecDeque<Vec<u8>>,
        pub timeouts: Vec<Duration>,
        pub unrelated_forever: bool,
    }

    impl MessageLink for RecordingLink {
        fn send(&mut self, _payload: &[u8]) -> Result<(), CoreError> {
            Ok(())
        }

        fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
            self.timeouts.push(timeout);
            if let Some(reply) = self.replies.pop_front() {
                return Ok(Some(reply));
            }
            if self.unrelated_forever && !timeout.is_zero() {
                std::thread::sleep(Duration::from_millis(2));
                return Ok(Some(vec![0x50, 0x01]));
            }
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::testing::{RecordingLink, ScriptedLink};
    use super::*;

    fn quick() -> Timing {
        Timing {
            p2: Duration::from_millis(10),
            p2_star: Duration::from_millis(10),
            max_pending: 2,
        }
    }

    #[test]
    fn positive_response_is_returned_whole() {
        let mut link = ScriptedLink::with_replies(&[&[0x62, 0xF1, 0x90, 0x42]]);
        let reply = exchange(&mut link, &[0x22, 0xF1, 0x90], quick()).expect("exchange");
        assert_eq!(reply, vec![0x62, 0xF1, 0x90, 0x42]);
        assert_eq!(link.sent, vec![vec![0x22, 0xF1, 0x90]]);
    }

    #[test]
    fn negative_response_becomes_a_typed_error() {
        let mut link = ScriptedLink::with_replies(&[&[0x7F, 0x22, 0x31]]);
        assert_eq!(
            exchange(&mut link, &[0x22, 0xF1, 0x90], quick()),
            Err(CoreError::NegativeResponse {
                service: 0x22,
                code: 0x31,
            })
        );
    }

    #[test]
    fn response_pending_extends_the_wait_then_the_positive_answer_is_returned() {
        let mut link = ScriptedLink::with_replies(&[
            &[0x7F, 0x22, 0x78],
            &[0x7F, 0x22, 0x78],
            &[0x62, 0xF1, 0x90, 0x01],
        ]);
        assert_eq!(
            exchange(&mut link, &[0x22, 0xF1, 0x90], quick()),
            Ok(vec![0x62, 0xF1, 0x90, 0x01])
        );
    }

    #[test]
    fn too_many_response_pending_replies_time_out() {
        let mut link = ScriptedLink::with_replies(&[
            &[0x7F, 0x22, 0x78],
            &[0x7F, 0x22, 0x78],
            &[0x7F, 0x22, 0x78],
        ]);
        assert_eq!(
            exchange(&mut link, &[0x22, 0xF1, 0x90], quick()),
            Err(CoreError::Timeout)
        );
    }

    #[test]
    fn unrelated_traffic_is_ignored() {
        let mut link = ScriptedLink::with_replies(&[
            &[0x7F, 0x19, 0x31],
            &[0x50, 0x01],
            &[0x62, 0xF1, 0x90, 0x02],
        ]);
        assert_eq!(
            exchange(&mut link, &[0x22, 0xF1, 0x90], quick()),
            Ok(vec![0x62, 0xF1, 0x90, 0x02])
        );
    }

    #[test]
    fn silence_is_a_timeout() {
        let mut link = ScriptedLink::default();
        assert_eq!(
            exchange(&mut link, &[0x3E, 0x00], quick()),
            Err(CoreError::Timeout)
        );
    }

    #[test]
    fn empty_request_is_refused_before_anything_is_sent() {
        let mut link = ScriptedLink::default();
        assert!(matches!(
            exchange(&mut link, &[], quick()),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(link.sent.is_empty());
    }

    #[test]
    fn classify_positive_reply_is_positive() {
        assert_eq!(
            classify_reply(0x22, &[0x62, 0xF1, 0x90]),
            Classified::Positive
        );
    }

    #[test]
    fn classify_pending_reply_is_pending() {
        assert_eq!(
            classify_reply(0x22, &[0x7F, 0x22, 0x78]),
            Classified::Pending
        );
    }

    #[test]
    fn classify_negative_reply_carries_the_code() {
        assert_eq!(
            classify_reply(0x22, &[0x7F, 0x22, 0x31]),
            Classified::Negative(0x31)
        );
    }

    #[test]
    fn classify_negative_without_code_is_its_own_kind() {
        assert_eq!(
            classify_reply(0x22, &[0x7F, 0x22]),
            Classified::NegativeWithoutCode
        );
    }

    #[test]
    fn classify_other_service_negative_is_other() {
        assert_eq!(classify_reply(0x22, &[0x7F, 0x19, 0x31]), Classified::Other);
    }

    #[test]
    fn classify_wrong_mode_is_other() {
        assert_eq!(classify_reply(0x22, &[0x50, 0x01]), Classified::Other);
    }

    #[test]
    fn classify_empty_reply_is_other() {
        assert_eq!(classify_reply(0x22, &[]), Classified::Other);
    }

    #[test]
    fn receive_response_waits_p2_star_after_pending() {
        let timing = Timing {
            p2: Duration::from_millis(50),
            p2_star: Duration::from_millis(5000),
            max_pending: 2,
        };
        let mut link = RecordingLink {
            replies: VecDeque::from([vec![0x7F, 0x22, 0x78], vec![0x62, 0x01]]),
            ..RecordingLink::default()
        };
        assert_eq!(
            receive_response(&mut link, 0x22, timing),
            Ok(vec![0x62, 0x01])
        );
        assert_eq!(link.timeouts.len(), 2);
        assert!(link.timeouts[0] <= timing.p2);
        assert!(link.timeouts[1] > timing.p2);
        assert!(link.timeouts[1] <= timing.p2_star);
    }

    #[test]
    fn receive_response_deadline_is_not_reset_by_unrelated_traffic() {
        let mut link = RecordingLink {
            unrelated_forever: true,
            ..RecordingLink::default()
        };
        assert_eq!(
            receive_response(&mut link, 0x22, quick()),
            Err(CoreError::Timeout)
        );
        // Every wait is a share of the one deadline, never a fresh p2.
        assert!(link.timeouts.iter().all(|t| *t <= quick().p2));
    }
}
