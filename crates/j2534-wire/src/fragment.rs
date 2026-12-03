// SPDX-License-Identifier: GPL-3.0-only
//! Request fragmentation and response reassembly.
//!
//! A request goes out as fragments of at most 1024 bytes. Every one carries the
//! same operation and sequence, offsets count the bytes sent so far, and MORE is
//! set on all but the last. The firmware refuses a MORE fragment with no data,
//! so an empty request is a single empty fragment. A whole request or response
//! is at most 4608 bytes (`J2534_RPC_MAX`).
//!
//! `Reassembler` accepts device fragments in order only. It refuses a frame
//! without RESPONSE, an ACK frame, a different operation or sequence, an offset
//! that is not the bytes received so far, an empty MORE fragment, and any
//! data past 4608 bytes. It also refuses a device frame that carries FETCH,
//! WAKE or any bit this link does not define. Re-requesting a fragment with
//! FETCH is the caller's job.
//!
//! `check_host_frame` applies the checks the firmware makes on a host frame
//! (`process_frame` in `j2534_wire.c`), so the host never sends one the device
//! would drop without an answer. FETCH is accepted only with flags exactly 2
//! and no payload, WAKE only with flags exactly 8 and no payload, and any other
//! frame is a request fragment whose only allowed flag is MORE (so FETCH
//! combined with anything, RESPONSE or ACK from the host are all refused). A
//! MORE fragment with no data is refused.

use crate::frame::{
    FLAG_ACK, FLAG_FETCH, FLAG_MORE, FLAG_RESPONSE, FLAG_WAKE, FRAGMENT_MAX, Frame,
};

/// Largest request or response, in bytes (`J2534_RPC_MAX`).
pub const RPC_MAX: usize = 4608;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FragmentError {
    /// The request is longer than 4608 bytes.
    TooLarge(usize),
    /// The frame is not a device response data fragment.
    NotResponseData,
    WrongOperation,
    WrongSequence,
    /// The offset is not the number of bytes received so far.
    OutOfOrder {
        expected: usize,
        got: usize,
    },
    /// MORE set on a fragment with no data.
    EmptyMore,
}

/// Why the host refused to send a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostFrameError {
    /// FETCH with a payload.
    FetchNotEmpty,
    /// WAKE with a payload.
    WakeNotEmpty,
    /// A request fragment with a flag other than MORE (this includes FETCH or
    /// WAKE combined with anything else); carries the flags.
    BadFlags(u16),
    /// MORE set on a fragment with no data.
    EmptyMore,
}

/// What a host frame is, once `check_host_frame` accepts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostFrame {
    Request,
    Fetch,
    Wake,
}

/// Applies the firmware's receive rules to a frame the host is about to send.
pub fn check_host_frame(frame: &Frame) -> Result<HostFrame, HostFrameError> {
    let empty = frame.payload.is_empty();
    if frame.flags == FLAG_FETCH {
        return if empty {
            Ok(HostFrame::Fetch)
        } else {
            Err(HostFrameError::FetchNotEmpty)
        };
    }
    if frame.flags == FLAG_WAKE {
        return if empty {
            Ok(HostFrame::Wake)
        } else {
            Err(HostFrameError::WakeNotEmpty)
        };
    }
    if frame.flags & !FLAG_MORE != 0 {
        return Err(HostFrameError::BadFlags(frame.flags));
    }
    if frame.flags & FLAG_MORE != 0 && empty {
        return Err(HostFrameError::EmptyMore);
    }
    Ok(HostFrame::Request)
}

/// The frame that asks the device for the response fragment at `offset`.
pub fn fetch_frame(operation: u8, sequence: u32, offset: usize) -> Result<Frame, FragmentError> {
    Ok(Frame {
        operation,
        flags: FLAG_FETCH,
        sequence,
        fragment_offset: u16::try_from(offset).map_err(|_| FragmentError::TooLarge(offset))?,
        payload: Vec::new(),
    })
}

/// The frame that ends the held request with this operation and sequence. The
/// device does not answer it.
pub fn wake_frame(operation: u8, sequence: u32) -> Frame {
    Frame {
        operation,
        flags: FLAG_WAKE,
        sequence,
        fragment_offset: 0,
        payload: Vec::new(),
    }
}

/// Splits `request` into the fragments the host sends.
pub fn fragment_request(
    operation: u8,
    sequence: u32,
    request: &[u8],
) -> Result<Vec<Frame>, FragmentError> {
    if request.len() > RPC_MAX {
        return Err(FragmentError::TooLarge(request.len()));
    }
    let mut frames = Vec::new();
    let mut offset = 0;
    loop {
        let end = (offset + FRAGMENT_MAX).min(request.len());
        frames.push(Frame {
            operation,
            flags: if end < request.len() { FLAG_MORE } else { 0 },
            sequence,
            // RPC_MAX keeps every offset within u16.
            fragment_offset: offset as u16,
            payload: request[offset..end].to_vec(),
        });
        if end == request.len() {
            return Ok(frames);
        }
        offset = end;
    }
}

/// Collects the fragments of one response.
#[derive(Debug, Clone)]
pub struct Reassembler {
    operation: u8,
    sequence: u32,
    data: Vec<u8>,
}

impl Reassembler {
    pub fn new(operation: u8, sequence: u32) -> Self {
        Reassembler {
            operation,
            sequence,
            data: Vec::new(),
        }
    }

    /// Bytes received so far; the offset the next fragment must carry.
    pub fn received(&self) -> usize {
        self.data.len()
    }

    /// Takes the next fragment. Returns the whole response after the last one.
    pub fn push(&mut self, frame: &Frame) -> Result<Option<Vec<u8>>, FragmentError> {
        let defined = FLAG_MORE | FLAG_ACK | FLAG_RESPONSE;
        if frame.flags & FLAG_RESPONSE == 0
            || frame.flags & FLAG_ACK != 0
            || frame.flags & !defined != 0
        {
            return Err(FragmentError::NotResponseData);
        }
        if frame.operation != self.operation {
            return Err(FragmentError::WrongOperation);
        }
        if frame.sequence != self.sequence {
            return Err(FragmentError::WrongSequence);
        }
        let expected = self.data.len();
        let got = usize::from(frame.fragment_offset);
        if got != expected {
            return Err(FragmentError::OutOfOrder { expected, got });
        }
        let more = frame.flags & FLAG_MORE != 0;
        if more && frame.payload.is_empty() {
            return Err(FragmentError::EmptyMore);
        }
        let total = expected + frame.payload.len();
        if total > RPC_MAX {
            return Err(FragmentError::TooLarge(total));
        }
        self.data.extend_from_slice(&frame.payload);
        Ok(if more {
            None
        } else {
            Some(std::mem::take(&mut self.data))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Vec<u8> {
        (0..2500u32).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn splits_2500_bytes_into_three() {
        let frames = fragment_request(5, 7, &request()).unwrap();
        let flags: Vec<u16> = frames.iter().map(|f| f.flags).collect();
        let offsets: Vec<u16> = frames.iter().map(|f| f.fragment_offset).collect();
        let sizes: Vec<usize> = frames.iter().map(|f| f.payload.len()).collect();
        assert_eq!(flags, [1, 1, 0]);
        assert_eq!(offsets, [0, 1024, 2048]);
        assert_eq!(sizes, [1024, 1024, 452]);
        assert!(frames.iter().all(|f| f.operation == 5 && f.sequence == 7));
    }

    #[test]
    fn exact_multiple_has_no_empty_tail() {
        let frames = fragment_request(1, 1, &[0; 2048]).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1].flags, 0);
    }

    #[test]
    fn empty_request_is_one_empty_fragment() {
        let frames = fragment_request(1, 1, &[]).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].flags, 0);
        assert!(frames[0].payload.is_empty());
    }

    #[test]
    fn oversize_request_refused() {
        assert_eq!(
            fragment_request(1, 1, &vec![0; RPC_MAX + 1]),
            Err(FragmentError::TooLarge(RPC_MAX + 1))
        );
        assert!(fragment_request(1, 1, &vec![0; RPC_MAX]).is_ok());
    }

    /// The same split, seen from the device side: RESPONSE added.
    fn as_response(frames: Vec<Frame>) -> Vec<Frame> {
        frames
            .into_iter()
            .map(|mut f| {
                f.flags |= FLAG_RESPONSE;
                f
            })
            .collect()
    }

    #[test]
    fn reassembles_original() {
        let original = request();
        let frames = as_response(fragment_request(5, 7, &original).unwrap());
        let mut re = Reassembler::new(5, 7);
        assert_eq!(re.push(&frames[0]), Ok(None));
        assert_eq!(re.received(), 1024);
        assert_eq!(re.push(&frames[1]), Ok(None));
        assert_eq!(re.push(&frames[2]), Ok(Some(original)));
    }

    #[test]
    fn out_of_order_refused() {
        let frames = as_response(fragment_request(5, 7, &request()).unwrap());
        let mut re = Reassembler::new(5, 7);
        assert_eq!(
            re.push(&frames[1]),
            Err(FragmentError::OutOfOrder {
                expected: 0,
                got: 1024
            })
        );
        re.push(&frames[0]).unwrap();
        assert!(re.push(&frames[0]).is_err());
    }

    #[test]
    fn wrong_identity_and_flags_refused() {
        let frames = as_response(fragment_request(5, 7, &request()).unwrap());
        let mut re = Reassembler::new(6, 7);
        assert_eq!(re.push(&frames[0]), Err(FragmentError::WrongOperation));
        let mut re = Reassembler::new(5, 8);
        assert_eq!(re.push(&frames[0]), Err(FragmentError::WrongSequence));
        let mut re = Reassembler::new(5, 7);
        let mut request_frame = frames[0].clone();
        request_frame.flags &= !FLAG_RESPONSE;
        assert_eq!(re.push(&request_frame), Err(FragmentError::NotResponseData));
        let mut ack = frames[0].clone();
        ack.flags |= FLAG_ACK;
        assert_eq!(re.push(&ack), Err(FragmentError::NotResponseData));
    }

    fn host_frame(flags: u16, payload: &[u8]) -> Frame {
        Frame {
            operation: 5,
            flags,
            sequence: 1,
            fragment_offset: 0,
            payload: payload.to_vec(),
        }
    }

    #[test]
    fn fetch_rules() {
        assert_eq!(check_host_frame(&host_frame(2, &[])), Ok(HostFrame::Fetch));
        assert_eq!(
            check_host_frame(&host_frame(2, &[1])),
            Err(HostFrameError::FetchNotEmpty)
        );
        // FETCH with MORE is flags 3: not FETCH, and not a plain request.
        assert_eq!(
            check_host_frame(&host_frame(3, &[])),
            Err(HostFrameError::BadFlags(3))
        );
        assert_eq!(
            check_host_frame(&host_frame(3, &[1])),
            Err(HostFrameError::BadFlags(3))
        );
        let fetch = fetch_frame(5, 9, 1024).unwrap();
        assert_eq!(check_host_frame(&fetch), Ok(HostFrame::Fetch));
        assert_eq!((fetch.flags, fetch.fragment_offset), (2, 1024));
        assert_eq!(
            fetch_frame(5, 9, 70_000),
            Err(FragmentError::TooLarge(70_000))
        );
    }

    #[test]
    fn wake_rules() {
        assert_eq!(check_host_frame(&host_frame(8, &[])), Ok(HostFrame::Wake));
        assert_eq!(
            check_host_frame(&host_frame(8, &[0])),
            Err(HostFrameError::WakeNotEmpty)
        );
        for flags in [9u16, 10, 12, 136, 24] {
            assert_eq!(
                check_host_frame(&host_frame(flags, &[])),
                Err(HostFrameError::BadFlags(flags))
            );
        }
        assert_eq!(check_host_frame(&wake_frame(5, 9)), Ok(HostFrame::Wake));
    }

    #[test]
    fn request_frame_rules() {
        assert_eq!(
            check_host_frame(&host_frame(0, &[])),
            Ok(HostFrame::Request)
        );
        assert_eq!(
            check_host_frame(&host_frame(0, &[1])),
            Ok(HostFrame::Request)
        );
        assert_eq!(
            check_host_frame(&host_frame(1, &[1])),
            Ok(HostFrame::Request)
        );
        // MORE with no data is a frame the firmware answers with a reject.
        assert_eq!(
            check_host_frame(&host_frame(1, &[])),
            Err(HostFrameError::EmptyMore)
        );
        // Any flag other than MORE.
        for flags in [4u16, 5, 16, 128, 129, 256, 0x8000] {
            assert_eq!(
                check_host_frame(&host_frame(flags, &[1])),
                Err(HostFrameError::BadFlags(flags))
            );
        }
        // Every fragment this crate produces passes.
        for frame in fragment_request(5, 7, &request()).unwrap() {
            assert_eq!(check_host_frame(&frame), Ok(HostFrame::Request));
        }
        for frame in fragment_request(5, 7, &[]).unwrap() {
            assert_eq!(check_host_frame(&frame), Ok(HostFrame::Request));
        }
    }

    #[test]
    fn undefined_device_flags_refused() {
        let frames = as_response(fragment_request(5, 7, &[1, 2, 3]).unwrap());
        for extra in [FLAG_FETCH, FLAG_WAKE, 16, 256] {
            let mut re = Reassembler::new(5, 7);
            let mut frame = frames[0].clone();
            frame.flags |= extra;
            assert_eq!(re.push(&frame), Err(FragmentError::NotResponseData));
        }
    }

    #[test]
    fn empty_more_and_oversize_refused() {
        let mut re = Reassembler::new(1, 1);
        let empty_more = Frame {
            operation: 1,
            flags: FLAG_RESPONSE | FLAG_MORE,
            sequence: 1,
            fragment_offset: 0,
            payload: Vec::new(),
        };
        assert_eq!(re.push(&empty_more), Err(FragmentError::EmptyMore));
        for i in 0..4 {
            let frame = Frame {
                fragment_offset: i * 1024,
                payload: vec![0; 1024],
                ..empty_more.clone()
            };
            assert_eq!(re.push(&frame), Ok(None));
        }
        let frame = Frame {
            flags: FLAG_RESPONSE,
            fragment_offset: 4096,
            payload: vec![0; 513],
            ..empty_more
        };
        assert_eq!(re.push(&frame), Err(FragmentError::TooLarge(4609)));
    }
}
