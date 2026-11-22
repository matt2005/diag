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
    let positive = service.wrapping_add(0x40);
    link.send(request)?;

    let mut deadline = Instant::now() + timing.p2;
    let mut pending = 0;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Some(reply) = link.receive(remaining)? else {
            return Err(CoreError::Timeout);
        };
        match reply.first() {
            Some(&NEGATIVE_RESPONSE) if reply.get(1) == Some(&service) => {
                let code = *reply.get(2).ok_or(CoreError::Protocol {
                    what: "negative response without a code",
                })?;
                if code != RESPONSE_PENDING {
                    return Err(CoreError::NegativeResponse { service, code });
                }
                pending += 1;
                if pending > timing.max_pending {
                    return Err(CoreError::Timeout);
                }
                deadline = Instant::now() + timing.p2_star;
            }
            Some(&first) if first == positive => return Ok(reply),
            // Traffic for some other request on this bus. Keep waiting for ours.
            _ => {}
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
}

#[cfg(test)]
mod tests {
    use super::testing::ScriptedLink;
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
}
