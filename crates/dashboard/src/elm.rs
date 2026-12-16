// SPDX-License-Identifier: GPL-3.0-only
//! The dashboard's requests over the ELM327 text commands. A tile's request is one of two reads
//! the ELM327 link already sends: a mode 01 PID, or a `0x22` data identifier, each to one ECU with
//! the adapter pointed at that ECU first. The reply is rebuilt as the positive response the run
//! decodes, so a tile reads the same bytes on either path.

use opencardev_core::CoreError;
use opencardev_elm327::{ByteStream, Elm327Link};
use opencardev_script::{Addressing, Exchange};
use opencardev_services::exchange::Timing;

/// The run's exchange over one ELM327 link. The link's own reply wait applies, so the run's timing
/// is not used. Only the two reads a tile can ask for are sent; any other request is refused before
/// the link writes anything.
pub struct ElmExchange<'a, S: ByteStream> {
    link: &'a mut Elm327Link<S>,
}

impl<'a, S: ByteStream> ElmExchange<'a, S> {
    pub fn new(link: &'a mut Elm327Link<S>) -> Self {
        Self { link }
    }
}

impl<S: ByteStream> Exchange for ElmExchange<'_, S> {
    fn exchange(
        &mut self,
        addressing: Addressing,
        request: &[u8],
        _timing: Timing,
    ) -> Result<Vec<u8>, CoreError> {
        match request {
            [0x01, pid] => {
                let data = self
                    .link
                    .read_pid(addressing.request_id, addressing.reply_id, *pid)?;
                Ok([&[0x41, *pid][..], &data].concat())
            }
            [0x22, did_high, did_low] => {
                let did = u16::from_be_bytes([*did_high, *did_low]);
                let data = self.link.read_data_by_identifier(
                    addressing.request_id,
                    addressing.reply_id,
                    did,
                )?;
                Ok([&[0x62, *did_high, *did_low][..], &data].concat())
            }
            _ => Err(CoreError::InvalidArgument {
                what: "dashboard request is not an ELM327 read",
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// A stream that never answers. A refused request must not reach it.
    struct Silent;

    impl ByteStream for Silent {
        fn write(&mut self, _bytes: &[u8]) -> Result<(), CoreError> {
            panic!("a refused request was written to the adapter");
        }

        fn read(&mut self, _timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
            Ok(None)
        }

        fn take_dropped_bytes(&mut self) -> u32 {
            0
        }
    }

    fn addressing() -> Addressing {
        Addressing {
            request_id: 0x7E0,
            reply_id: 0x7E8,
        }
    }

    #[test]
    fn a_request_that_is_not_a_tile_read_is_refused_before_anything_is_written() {
        let mut link = Elm327Link::new(Silent);
        for request in [
            &[0x03][..],
            &[0x04],
            &[0x10, 0x03],
            &[0x2E, 0xF1, 0x90, 0x00],
            &[0x22, 0xF1],
            &[0x22, 0xF1, 0x90, 0x00],
            &[0x01],
            &[],
        ] {
            let mut exchange = ElmExchange::new(&mut link);
            assert!(
                matches!(
                    exchange.exchange(addressing(), request, Timing::default()),
                    Err(CoreError::InvalidArgument { .. })
                ),
                "{request:02x?}"
            );
        }
    }
}
