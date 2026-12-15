// SPDX-License-Identifier: GPL-3.0-only
//! Tests of the wire session and the capture, against the scripted adapter. Simulated evidence.

use std::sync::Arc;
use std::time::{Duration, Instant};

use opencardev_core::{CoreError, TransportReason};
use opencardev_j2534_wire::frame::Frame;
use opencardev_j2534_wire::protobuf::{Connect, Filter, FilterType, Read, Request};
use opencardev_j2534_wire::session::{Transport, TransportError};

use crate::config::{Evidence, MonitorConfig};
use crate::format::{LogFormat, MonitorFrame, StopReason};
use crate::session::{
    CONNECT_LISTEN_ONLY, Exchange, Ids, ReadMessage, Sink, Timing, WIRE_REVISION, check_allowed,
    connect_request, monitor, pass_all, pass_filter, read_messages,
};
use crate::sink::{Capture, CaptureCallbacks, run_capture};
use crate::stream::StreamTransport;
use crate::testing::*;

fn timing() -> Timing {
    Timing {
        switch_wait: Duration::from_millis(100),
        reply_wait: Duration::from_millis(100),
        read_margin: Duration::from_millis(100),
    }
}

fn read_ok(device: &Arc<Device>) -> Result<Vec<ReadMessage>, CoreError> {
    read_messages(DeviceStream(device.clone()), 0x7E0, 0x7E8, 500, &timing())
}

fn message_reply() -> Step {
    Step::Rpc(5, READ_500.to_vec(), Reply::Payload(MESSAGE.to_vec()))
}

#[test]
fn the_mode_switch_comes_first_and_nothing_follows_the_close() {
    for size in [1, 7, 1000] {
        let device = Device::new(full(message_reply()), size);
        let messages = read_ok(&device).expect("read");
        assert_eq!(
            messages,
            vec![ReadMessage {
                id: 0x7E8,
                timestamp_us: 1000,
                data: vec![0x01, 0x02],
            }],
            "chunk size {size}"
        );
        assert_eq!(
            device.events(),
            vec![
                Event::Text(IDENTIFY.to_owned()),
                Event::Text(ENTER.to_owned()),
                rpc(0, &CAPABILITIES),
                rpc(1, &OPEN),
                rpc(3, &CONNECT),
                rpc(9, &FILTER_7E0),
                rpc(9, &FILTER_7E8),
                rpc(5, &READ_500),
                rpc(4, &DISCONNECT),
                rpc(2, &CLOSE),
            ]
        );
    }
}

#[test]
fn only_the_read_only_operations_are_ever_written() {
    let device = Device::new(full(message_reply()), 16);
    read_ok(&device).expect("read");
    let mut operations = Vec::new();
    for event in device.events() {
        if let Event::Rpc { operation, payload } = event {
            // The wire crate refuses every write RPC when it decodes a request.
            let request = Request::decode(operation, &payload).expect("a read-only request");
            if let Request::StartFilter(filter) = &request {
                assert_eq!(filter.filter_type, FilterType::Pass);
            }
            if let Request::Connect(connect) = &request {
                assert_eq!(connect.flags, 0x4000_0000);
            }
            operations.push(operation);
        }
    }
    // Capabilities, Open, Connect, StartFilter x2, Read, Disconnect, Close.
    assert_eq!(operations, [0, 1, 3, 9, 9, 5, 4, 2]);
}

#[test]
fn connect_carries_the_listen_only_bit_and_no_caller_can_clear_it() {
    let device = Device::new(full(message_reply()), 16);
    read_ok(&device).expect("read");
    let connects: Vec<Vec<u8>> = device
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Rpc {
                operation: 3,
                payload,
            } => Some(payload),
            _ => None,
        })
        .collect();
    assert_eq!(connects, vec![CONNECT.to_vec()]);
    // Field 3 (flags) is tag 0x18 and the varint of 0x40000000.
    assert!(
        CONNECT
            .windows(6)
            .any(|w| w == [0x18, 0x80, 0x80, 0x80, 0x80, 0x04])
    );
    assert_eq!(CONNECT_LISTEN_ONLY, 0x4000_0000);

    for device in [0, 1, 7, u32::MAX] {
        for ids in [Ids::Standard, Ids::Both] {
            match connect_request(device, 500_000, ids) {
                Request::Connect(connect) => assert_eq!(connect.flags & 0x4000_0000, 0x4000_0000),
                other => panic!("{other:?}"),
            }
        }
    }
    // A Connect without the bit is refused before it is encoded or written.
    for flags in [0, 0x100, 0x0800, !CONNECT_LISTEN_ONLY] {
        let request = Request::Connect(Connect {
            flags,
            ..Connect::default()
        });
        assert!(matches!(
            check_allowed(&request),
            Err(CoreError::InvalidArgument { .. })
        ));
    }
}

#[test]
fn requests_outside_the_read_only_set_are_refused() {
    let block = Request::StartFilter(Filter {
        channel: 2,
        filter_type: FilterType::Block,
        flags: 0,
        mask: vec![0xFF; 4],
        pattern: vec![0; 4],
    });
    assert!(check_allowed(&block).is_err());
    for request in [
        Request::Capabilities,
        Request::Open,
        Request::Close { id: 1 },
        Request::Disconnect { id: 2 },
        Request::Read(Read {
            id: 2,
            timeout_ms: 0,
            max_messages: 0,
        }),
        pass_filter(2, 0x7E8),
        pass_all(2, 0),
        pass_all(2, 0x100),
        connect_request(1, 500_000, Ids::Standard),
        connect_request(1, 500_000, Ids::Both),
    ] {
        assert_eq!(check_allowed(&request), Ok(()));
    }
}

#[test]
fn a_refused_argument_writes_nothing() {
    let cases = [
        ((0x800, 0x7E8), 500),
        ((0x7E0, 0x800), 500),
        ((0x18DA_10F1, 0x7E8), 500),
        ((0x7E0, 0x18DA_F110), 500),
        ((0x7E0, 0x7E8), 30_001),
        ((0x7E0, 0x7E8), u32::MAX),
    ];
    for (ids, timeout_ms) in cases {
        let device = Device::new(Vec::new(), 8);
        assert!(matches!(
            read_messages(
                DeviceStream(device.clone()),
                ids.0,
                ids.1,
                timeout_ms,
                &timing()
            ),
            Err(CoreError::InvalidArgument { .. })
        ));
        assert!(device.events().is_empty(), "{ids:x?} {timeout_ms}");
    }
    // 30000 is the largest accepted timeout.
    let device = Device::new(Vec::new(), 8);
    let result = read_messages(DeviceStream(device), 0x7E0, 0x7E8, 30_000, &timing());
    assert_eq!(result, Err(CoreError::Timeout));
}

#[test]
fn an_error_in_connect_closes_the_device_and_returns_the_error() {
    let device = Device::new(
        vec![
            switch(),
            ok(0, &CAPABILITIES, &CAPS_WIRE_4_SINGLE),
            ok(1, &OPEN, &ID_1),
            ok(3, &CONNECT, &STATUS_CONFLICT),
            ok(2, &CLOSE, &[]),
        ],
        8,
    );
    let result = read_ok(&device);
    assert!(matches!(result, Err(CoreError::Adapter { code: 20, .. })));
    assert_eq!(
        device.events(),
        vec![
            Event::Text(IDENTIFY.to_owned()),
            Event::Text(ENTER.to_owned()),
            rpc(0, &CAPABILITIES),
            rpc(1, &OPEN),
            rpc(3, &CONNECT),
            rpc(2, &CLOSE),
        ]
    );
}

#[test]
fn a_silent_adapter_times_out() {
    // No reply to the switch.
    let device = Device::new(Vec::new(), 8);
    assert_eq!(read_ok(&device), Err(CoreError::Timeout));
    assert_eq!(
        device.events(),
        vec![
            Event::Text(IDENTIFY.to_owned()),
            Event::Text(ENTER.to_owned())
        ]
    );

    // Switched, but the device never answers Capabilities.
    let device = Device::new(vec![switch()], 8);
    assert_eq!(read_ok(&device), Err(CoreError::Timeout));
    assert_eq!(
        device.events(),
        vec![
            Event::Text(IDENTIFY.to_owned()),
            Event::Text(ENTER.to_owned()),
            rpc(0, &CAPABILITIES)
        ]
    );
}

#[test]
fn a_silent_read_is_woken_then_disconnected_and_closed() {
    // Read { id: 2, timeout_ms: 50 }; 50 is 0x32.
    const READ_50: [u8; 6] = [0x32, 0x04, 0x08, 0x02, 0x10, 0x32];
    let mut script = opened();
    script.push(Step::Rpc(5, READ_50.to_vec(), Reply::Silent));
    script.extend(closing());
    let device = Device::new(script, 8);
    let result = read_messages(DeviceStream(device.clone()), 0x7E0, 0x7E8, 50, &timing());
    assert_eq!(result, Err(CoreError::Timeout));
    assert_eq!(
        device.events()[7..],
        [
            rpc(5, &READ_50),
            Event::Wake,
            rpc(4, &DISCONNECT),
            rpc(2, &CLOSE),
        ]
    );
}

#[test]
fn a_late_read_answer_is_not_a_timeout() {
    let reply = Reply::Delayed(MESSAGE.to_vec(), 40);
    let device = Device::new(full(Step::Rpc(5, READ_500.to_vec(), reply)), 8);
    let messages = read_ok(&device).expect("read");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].id, 0x7E8);
}

#[test]
fn an_empty_read_is_an_answer_and_other_statuses_are_errors() {
    let device = Device::new(
        full(Step::Rpc(
            5,
            READ_500.to_vec(),
            Reply::Payload(STATUS_EMPTY.to_vec()),
        )),
        8,
    );
    assert_eq!(read_ok(&device), Ok(vec![]));

    let device = Device::new(full(ok(5, &READ_500, &STATUS_FAILED)), 8);
    assert!(matches!(
        read_ok(&device),
        Err(CoreError::Adapter { code: 7, .. })
    ));
    // Still closed.
    assert!(device.events().contains(&rpc(2, &CLOSE)));
}

#[test]
fn a_message_without_a_can_id_is_a_protocol_error() {
    // count 1; message { data 00 00 07 }.
    let short = [0x18, 0x01, 0x22, 0x05, 0x3A, 0x03, 0x00, 0x00, 0x07];
    let device = Device::new(full(ok(5, &READ_500, &short)), 8);
    assert!(matches!(read_ok(&device), Err(CoreError::Protocol { .. })));
}

#[test]
fn an_adapter_that_refuses_the_switch_gets_no_j2534_frame() {
    let device = Device::new(vec![Step::Text(ENTER, b"?\r\r>")], 8);
    assert!(matches!(read_ok(&device), Err(CoreError::Adapter { .. })));
    assert_eq!(
        device.events(),
        vec![
            Event::Text(IDENTIFY.to_owned()),
            Event::Text(ENTER.to_owned())
        ]
    );
}

#[test]
fn the_switch_reply_may_carry_an_echo_and_arrive_in_pieces() {
    let device = Device::new(
        vec![Step::Text(ENTER, b"ATVIFPASSTHRU\rOK\r")]
            .into_iter()
            .chain(full(message_reply()).into_iter().skip(1))
            .collect(),
        2,
    );
    assert_eq!(read_ok(&device).expect("read").len(), 1);
}

#[test]
fn corrupt_short_and_dropped_frames_are_refused() {
    let good = response_frame(0, 1, &CAPS_WIRE_4_SINGLE);
    let mut bad_crc = good.clone();
    let last = bad_crc.len() - 1;
    bad_crc[last] ^= 1;
    let mut bad_magic = good.clone();
    bad_magic[0] = b'K';
    let mut bad_length = good.clone();
    bad_length[14..16].copy_from_slice(&1025u16.to_le_bytes());
    for raw in [
        bad_crc,
        bad_magic,
        bad_length,
        good[..10].to_vec(),
        good[..good.len() - 1].to_vec(),
    ] {
        let device = Device::new(
            vec![
                switch(),
                Step::Rpc(0, CAPABILITIES.to_vec(), Reply::Raw(raw)),
            ],
            8,
        );
        assert_eq!(
            read_ok(&device),
            Err(CoreError::Protocol {
                what: "J2534 frame is short or corrupt"
            })
        );
        // Nothing opened, so nothing to close.
        assert_eq!(device.events().len(), 3);
    }

    let device = Device::new(
        vec![
            switch(),
            Step::Rpc(
                0,
                CAPABILITIES.to_vec(),
                Reply::Dropped(CAPS_WIRE_4_SINGLE.to_vec()),
            ),
        ],
        8,
    );
    assert_eq!(
        read_ok(&device),
        Err(CoreError::Transport {
            reason: TransportReason::Other
        })
    );
}

#[test]
fn two_frames_in_one_chunk_are_cut_apart() {
    let mut shared_chunk = response_frame(1, 1, &ID_1);
    shared_chunk.extend_from_slice(&response_frame(3, 2, &ID_2));
    let device = Device::new(Vec::new(), 4096);
    device.queue(&shared_chunk);
    let mut transport = StreamTransport::new(DeviceStream(device));
    transport.set_wait(Duration::from_millis(100));
    let one = transport.receive().unwrap();
    let two = transport.receive().unwrap();
    assert_eq!(Frame::decode(&one).unwrap().operation, 1);
    assert_eq!(Frame::decode(&two).unwrap().operation, 3);
    assert_eq!(transport.receive(), Err(TransportError::Timeout));
    assert_eq!(transport.buffered(), 0);
}

// ---- the wire revision gate -------------------------------------------------------------

#[test]
fn a_firmware_at_another_wire_revision_gets_no_open_and_no_connect() {
    for script in [
        vec![switch(), ok(0, &CAPABILITIES, &CAPS_WIRE_5)],
        // A reply with status OK and no capabilities at all fails closed too.
        vec![switch(), ok(0, &CAPABILITIES, &[])],
    ] {
        let device = Device::new(script, 8);
        let config = MonitorConfig::default();
        let mut sink = Collect::default();
        let result = monitor(DeviceStream(device.clone()), &config, &timing(), &mut sink);
        assert!(matches!(result, Err(CoreError::Unsupported { .. })));
        assert_eq!(
            device.events(),
            vec![
                Event::Text(IDENTIFY.to_owned()),
                Event::Text(ENTER.to_owned()),
                rpc(0, &CAPABILITIES)
            ]
        );
        // The read has the same gate.
        let device = Device::new(vec![switch(), ok(0, &CAPABILITIES, &CAPS_WIRE_5)], 8);
        assert!(matches!(
            read_ok(&device),
            Err(CoreError::Unsupported { .. })
        ));
        assert_eq!(device.events().len(), 3);
    }
}

#[test]
fn the_accepted_revision_is_the_one_the_transports_profile_is_for() {
    assert_eq!(
        WIRE_REVISION,
        opencardev_transports::opendiag_fw::PROFILE_WIRE_REVISION
    );
}

#[test]
fn no_revision_outside_the_accepted_set_passes_the_gate() {
    for revision in [0u8, 1, 2, 3, 5, 6, 100] {
        let caps = [0x4A, 0x02, 0x08, revision];
        let device = Device::new(vec![switch(), ok(0, &CAPABILITIES, &caps)], 8);
        assert!(
            matches!(read_ok(&device), Err(CoreError::Unsupported { .. })),
            "revision {revision}"
        );
        assert_eq!(device.events().len(), 3, "revision {revision}");
    }
}

// ---- the capture ------------------------------------------------------------------------

#[derive(Default)]
struct Collect {
    frames: Vec<MonitorFrame>,
    idles: usize,
    stop_after_frames: Option<usize>,
    stop_after_idles: Option<usize>,
}

impl Sink for Collect {
    fn frame(&mut self, frame: &MonitorFrame) -> bool {
        self.frames.push(frame.clone());
        self.stop_after_frames
            .is_none_or(|limit| self.frames.len() < limit)
    }

    fn idle(&mut self) -> bool {
        self.idles += 1;
        self.stop_after_idles.is_none_or(|limit| self.idles < limit)
    }
}

fn read_step(reply: Reply) -> Step {
    Step::Rpc(5, READ_200.to_vec(), reply)
}

fn capture_script(reads: Vec<Step>) -> Vec<Step> {
    let mut script = opened_for_capture();
    script.extend(reads);
    script.extend(closing());
    script
}

fn config(frames: u32) -> MonitorConfig {
    MonitorConfig::new(500_000, 10, frames).unwrap()
}

#[test]
fn a_capture_hands_over_every_frame_with_extended_time_and_stops_at_the_frame_limit() {
    // The adapter's clock wraps between the first and second frame: 16 - 0xFFFFFFF0 = 32 us.
    let device = Device::new(
        capture_script(vec![
            read_step(Reply::Payload(frame_reply(
                0,
                0xFFFF_FFF0,
                0x7E8,
                &[0x41, 0x0C],
            ))),
            read_step(Reply::Payload(frame_reply(0, 0x10, 0x7E0, &[]))),
            read_step(Reply::Payload(frame_reply(
                0x100,
                116,
                0x18DB_33F1,
                &[1, 2, 3],
            ))),
        ]),
        16,
    );
    let mut sink = Collect::default();
    let summary = monitor(
        DeviceStream(device.clone()),
        &config(3),
        &timing(),
        &mut sink,
    )
    .expect("capture");

    let ids: Vec<(u32, bool, u64)> = sink
        .frames
        .iter()
        .map(|f| (f.id, f.extended, f.elapsed_us))
        .collect();
    assert_eq!(
        ids,
        [
            (0x7E8, false, 0),
            (0x7E0, false, 32),
            (0x18DB_33F1, true, 132)
        ]
    );
    assert_eq!(sink.frames[0].data, [0x41, 0x0C]);
    assert_eq!(sink.frames[1].data, Vec::<u8>::new());
    assert_eq!(sink.frames[2].data, [1, 2, 3]);
    assert_eq!(
        (summary.frames, summary.lost, summary.stop),
        (3, false, StopReason::FrameLimit)
    );
    assert_eq!(summary.span_us, 132);
    // Nothing is read after the limit; the close follows at once.
    let events = device.events();
    assert_eq!(
        events[events.len() - 2..],
        [rpc(4, &DISCONNECT), rpc(2, &CLOSE)]
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Rpc { operation: 5, .. }))
            .count(),
        3
    );
}

#[test]
fn the_capture_connects_listen_only_for_both_widths_with_a_pass_all_filter_each() {
    let device = Device::new(capture_script(vec![]), 16);
    let mut sink = Collect::default();
    // A frame limit of zero is refused by the config, so stop at the first idle instead.
    let device2 = Device::new(
        capture_script(vec![read_step(Reply::Payload(STATUS_EMPTY.to_vec()))]),
        16,
    );
    sink.stop_after_idles = Some(1);
    let summary = monitor(
        DeviceStream(device2.clone()),
        &config(5),
        &timing(),
        &mut sink,
    )
    .expect("capture");
    assert_eq!(summary.stop, StopReason::Stopped);
    assert_eq!(
        &device2.events()[..7],
        [
            Event::Text(IDENTIFY.to_owned()),
            Event::Text(ENTER.to_owned()),
            rpc(0, &CAPABILITIES),
            rpc(1, &OPEN),
            rpc(3, &CONNECT_BOTH),
            rpc(9, &FILTER_ALL_11),
            rpc(9, &FILTER_ALL_29),
        ]
    );
    // Field 3 (flags) is the varint of 0x40000800: listen-only and CAN_ID_BOTH.
    assert!(
        CONNECT_BOTH
            .windows(6)
            .any(|w| w == [0x18, 0x80, 0x90, 0x80, 0x80, 0x04])
    );
    drop(device);
}

#[test]
fn quiet_reads_ask_the_sink_whether_to_go_on_and_a_stop_ends_the_capture() {
    let device = Device::new(
        capture_script(vec![
            read_step(Reply::Payload(STATUS_EMPTY.to_vec())),
            read_step(Reply::Payload(STATUS_EMPTY.to_vec())),
        ]),
        16,
    );
    let mut sink = Collect {
        stop_after_idles: Some(2),
        ..Collect::default()
    };
    let summary = monitor(
        DeviceStream(device.clone()),
        &config(100),
        &timing(),
        &mut sink,
    )
    .expect("capture");
    assert_eq!(sink.idles, 2);
    assert_eq!((summary.frames, summary.stop), (0, StopReason::Stopped));
    assert_eq!(summary.span_us, 0);
    assert!(device.events().contains(&rpc(2, &CLOSE)));
}

#[test]
fn a_sink_that_refuses_a_frame_stops_the_capture_after_it() {
    let device = Device::new(
        capture_script(vec![read_step(Reply::Payload(frame_reply(
            0,
            5,
            0x100,
            &[9],
        )))]),
        16,
    );
    let mut sink = Collect {
        stop_after_frames: Some(1),
        ..Collect::default()
    };
    let summary =
        monitor(DeviceStream(device), &config(100), &timing(), &mut sink).expect("capture");
    assert_eq!((summary.frames, summary.stop), (1, StopReason::Stopped));
}

#[test]
fn lost_frames_are_reported_on_the_next_frame_and_in_the_summary() {
    let device = Device::new(
        capture_script(vec![
            read_step(Reply::Payload(STATUS_OVERFLOW.to_vec())),
            read_step(Reply::Payload(frame_reply(0, 10, 0x100, &[1]))),
            // The overflow bit on a frame itself.
            read_step(Reply::Payload(frame_reply(64, 20, 0x101, &[2]))),
            read_step(Reply::Payload(frame_reply(0, 30, 0x102, &[3]))),
        ]),
        16,
    );
    let mut sink = Collect::default();
    let summary = monitor(DeviceStream(device), &config(3), &timing(), &mut sink).expect("capture");
    let lost: Vec<bool> = sink.frames.iter().map(|f| f.lost_before).collect();
    assert_eq!(lost, [true, true, false]);
    assert!(summary.lost);
}

#[test]
fn an_indication_with_no_data_is_not_a_frame() {
    // count 1; message { protocol 5, rx_status 2 (start of message) }.
    let start = [0x18, 0x01, 0x22, 0x04, 0x08, 0x05, 0x18, 0x02];
    let device = Device::new(
        capture_script(vec![
            read_step(Reply::Payload(start.to_vec())),
            read_step(Reply::Payload(frame_reply(0, 10, 0x100, &[1]))),
        ]),
        16,
    );
    let mut sink = Collect::default();
    let summary = monitor(DeviceStream(device), &config(1), &timing(), &mut sink).expect("capture");
    assert_eq!(sink.frames.len(), 1);
    assert_eq!(summary.frames, 1);
}

#[test]
fn a_failed_read_ends_the_capture_with_the_error_and_still_closes() {
    let device = Device::new(
        capture_script(vec![
            read_step(Reply::Payload(frame_reply(0, 10, 0x100, &[1]))),
            read_step(Reply::Payload(STATUS_FAILED.to_vec())),
        ]),
        16,
    );
    let mut sink = Collect::default();
    let result = monitor(
        DeviceStream(device.clone()),
        &config(5),
        &timing(),
        &mut sink,
    );
    assert!(matches!(result, Err(CoreError::Adapter { code: 7, .. })));
    assert_eq!(sink.frames.len(), 1);
    assert!(device.events().contains(&rpc(2, &CLOSE)));
}

#[test]
fn a_capture_past_its_deadline_reads_nothing() {
    let device = Device::new(Vec::new(), 8);
    let mut exchange = Exchange::new(DeviceStream(device.clone()), &timing());
    let mut sink = Collect::default();
    let summary = crate::session::capture(&mut exchange, 2, &config(5), &mut sink, Instant::now())
        .expect("capture");
    assert_eq!((summary.frames, summary.stop), (0, StopReason::TimeLimit));
    assert!(device.events().is_empty());
}

#[test]
fn the_capture_wire_script_is_made_only_of_read_only_requests() {
    let device = Device::new(
        capture_script(vec![read_step(Reply::Payload(frame_reply(
            0,
            1,
            0x100,
            &[1],
        )))]),
        16,
    );
    let mut sink = Collect::default();
    monitor(
        DeviceStream(device.clone()),
        &config(1),
        &timing(),
        &mut sink,
    )
    .expect("capture");
    for event in device.events() {
        if let Event::Rpc { operation, payload } = event {
            let request = Request::decode(operation, &payload).expect("a read-only request");
            if let Request::Connect(connect) = &request {
                assert_ne!(connect.flags & CONNECT_LISTEN_ONLY, 0);
            }
        }
    }
}

#[test]
fn run_capture_writes_the_header_first_each_frame_and_the_summary_last() {
    let device = Device::new(
        capture_script(vec![
            read_step(Reply::Payload(frame_reply(0, 1000, 0x7E8, &[0x41, 0x0C]))),
            read_step(Reply::Payload(frame_reply(0, 2500, 0x18DB_33F1, &[]))),
        ]),
        16,
    );
    let capture = Capture {
        program: "0.1.1",
        adapter: "COM5 (ELM327 v1.5)",
        config: config(2),
        evidence: Evidence::Bench,
        format: LogFormat::Candump,
        decoder: None,
    };
    let mut counts = Vec::new();
    let (mut screen, mut log) = (Vec::new(), Vec::new());
    let summary = run_capture(
        DeviceStream(device),
        &capture,
        &timing(),
        CaptureCallbacks {
            screen: &mut |line| screen.push(line.to_owned()),
            log: &mut |line| log.push(line.to_owned()),
            keep_going: &mut || true,
            frames: &mut |count| counts.push(count),
        },
    )
    .expect("capture");
    assert_eq!(summary.frames, 2);
    // The count is reported after each frame, and not for the closing summary line.
    assert_eq!(counts, [1, 2]);
    assert_eq!(
        screen,
        [
            "  0.000000  7E8       [2]  41 0C",
            "  0.001500  18DB33F1  [0]  ",
            "2 frames over 0.001500 s of bus time; the frame limit was reached.",
        ]
    );
    assert!(log[0].starts_with("# OpenCarDev-Diag CAN monitor log"));
    assert!(log.contains(&"# evidence: bench".to_owned()));
    let frames: Vec<&String> = log.iter().filter(|l| l.starts_with('(')).collect();
    assert_eq!(
        frames,
        ["(0.000000) can0 7E8#410C", "(0.001500) can0 18DB33F1#"]
    );
    assert!(log.last().unwrap().starts_with("# summary: 2 frames"));
}

#[test]
fn run_capture_records_a_failure_in_the_log_and_returns_it() {
    let device = Device::new(vec![switch(), ok(0, &CAPABILITIES, &CAPS_WIRE_5)], 8);
    let capture = Capture {
        program: "0.1.1",
        adapter: "COM5",
        config: config(2),
        evidence: Evidence::NotStated,
        format: LogFormat::Csv,
        decoder: None,
    };
    let mut log = Vec::new();
    let result = run_capture(
        DeviceStream(device),
        &capture,
        &timing(),
        CaptureCallbacks {
            screen: &mut |_| {},
            log: &mut |line| log.push(line.to_owned()),
            keep_going: &mut || true,
            frames: &mut |_| {},
        },
    );
    assert!(matches!(result, Err(CoreError::Unsupported { .. })));
    assert!(
        log.last()
            .unwrap()
            .starts_with("# capture failed: failure.unsupported capability=")
    );
    assert!(
        log.iter()
            .all(|line| !line.starts_with(|c: char| c.is_ascii_digit())
                || line == "time_s,id,extended,length,data")
    );
}

#[test]
fn an_adapter_that_does_not_identify_as_an_elm327_gets_nothing_but_the_ati() {
    for reply in [&b"OBDLink SX v1.0\r\r>"[..], b"?\r\r>", b"\r\r>"] {
        let device = Device::new(Vec::new(), 8);
        device.set_identity(reply);
        assert!(read_ok(&device).is_err(), "{reply:?}");
        let mut sink = Collect::default();
        let result = monitor(
            DeviceStream(device.clone()),
            &MonitorConfig::default(),
            &timing(),
            &mut sink,
        );
        assert!(result.is_err(), "{reply:?}");
        // Both calls asked ATI and stopped: the mode switch was never written.
        let events = device.events();
        assert_eq!(events.len(), 2, "{reply:?}: {events:?}");
        assert!(
            events
                .iter()
                .all(|event| *event == Event::Text(IDENTIFY.to_owned()))
        );
    }
}

// ---- the batched capture (wire revision 4) ----------------------------------------------

fn batch_read_step(reply: Reply) -> Step {
    Step::Rpc(5, READ_200_BATCH_32.to_vec(), reply)
}

fn empty_batch_read() -> Step {
    batch_read_step(Reply::Payload(STATUS_EMPTY.to_vec()))
}

/// Runs a capture against a revision 4 device with `reads` scripted.
fn run_batched(
    reads: Vec<Step>,
    frame_limit: u32,
    sink: &mut Collect,
) -> (Arc<Device>, Result<crate::format::Summary, CoreError>) {
    let mut script = opened_for_capture_with(&CAPS_WIRE_4);
    script.extend(reads);
    script.extend(closing());
    let device = Device::new(script, 16);
    let result = monitor(
        DeviceStream(device.clone()),
        &config(frame_limit),
        &timing(),
        sink,
    );
    (device, result)
}

/// A sink that stops at the first idle read, which the scripts end with.
fn idle_stop() -> Collect {
    Collect {
        stop_after_idles: Some(1),
        ..Collect::default()
    }
}

/// SIMULATED. A revision 4 device that offers batching is asked for 32 frames, and the frames of
/// the answer reach the sink in order, with the time followed across the adapter's clock wrap.
#[test]
fn a_batch_is_delivered_in_order() {
    let mut sink = idle_stop();
    let (_, result) = run_batched(
        vec![
            batch_read_step(Reply::Payload(batch_reply(&[
                (0, 0xFFFF_FFF0, 0x7E8, &[0x41, 0x0C]),
                (0, 0x10, 0x7E0, &[]),
                (0x100, 116, 0x18DB_33F1, &[1, 2, 3]),
            ]))),
            empty_batch_read(),
        ],
        100,
        &mut sink,
    );
    let summary = result.expect("capture");
    let seen: Vec<(u32, bool, u64)> = sink
        .frames
        .iter()
        .map(|f| (f.id, f.extended, f.elapsed_us))
        .collect();
    assert_eq!(
        seen,
        [
            (0x7E8, false, 0),
            (0x7E0, false, 32),
            (0x18DB_33F1, true, 132)
        ]
    );
    assert_eq!(sink.frames[2].data, [1, 2, 3]);
    assert_eq!(
        (summary.frames, summary.lost, summary.stop),
        (3, false, StopReason::Stopped)
    );
}

/// SIMULATED. The loss marker stays on the frame that carries the overflow bit, in the middle of
/// a batch, and the capture is reported as incomplete.
#[test]
fn the_loss_marker_stays_on_the_frame_that_carries_it() {
    let mut sink = idle_stop();
    let (_, result) = run_batched(
        vec![
            batch_read_step(Reply::Payload(batch_reply(&[
                (0, 10, 0x100, &[1]),
                (64, 20, 0x101, &[2]),
                (0, 30, 0x102, &[3]),
            ]))),
            empty_batch_read(),
        ],
        100,
        &mut sink,
    );
    let summary = result.expect("capture");
    let marks: Vec<bool> = sink.frames.iter().map(|f| f.lost_before).collect();
    assert_eq!(marks, [false, true, false]);
    assert!(summary.lost);
}

/// SIMULATED. An overflow answered on an empty ring marks the first frame of the next batch.
#[test]
fn an_overflow_answer_marks_the_first_frame_of_the_next_batch() {
    let mut sink = idle_stop();
    let (_, result) = run_batched(
        vec![
            batch_read_step(Reply::Payload(STATUS_OVERFLOW.to_vec())),
            batch_read_step(Reply::Payload(batch_reply(&[
                (0, 10, 0x100, &[1]),
                (0, 20, 0x101, &[2]),
            ]))),
            empty_batch_read(),
        ],
        100,
        &mut sink,
    );
    assert!(result.expect("capture").lost);
    let marks: Vec<bool> = sink.frames.iter().map(|f| f.lost_before).collect();
    assert_eq!(marks, [true, false]);
}

/// SIMULATED. The frame limit ends the capture in the middle of a batch: the frames after it are
/// not delivered and not counted.
#[test]
fn the_frame_limit_stops_in_the_middle_of_a_batch() {
    let mut sink = Collect::default();
    let (device, result) = run_batched(
        vec![batch_read_step(Reply::Payload(batch_reply(&[
            (0, 10, 0x100, &[1]),
            (0, 20, 0x101, &[2]),
            (0, 30, 0x102, &[3]),
        ])))],
        2,
        &mut sink,
    );
    let summary = result.expect("capture");
    assert_eq!((summary.frames, summary.stop), (2, StopReason::FrameLimit));
    let ids: Vec<u32> = sink.frames.iter().map(|f| f.id).collect();
    assert_eq!(ids, [0x100, 0x101]);
    // One read, then the close.
    let events = device.events();
    assert_eq!(
        events[events.len() - 2..],
        [rpc(4, &DISCONNECT), rpc(2, &CLOSE)]
    );
}

/// SIMULATED. A sink that stops after a frame ends the capture in the middle of a batch.
#[test]
fn a_stop_request_ends_the_capture_in_the_middle_of_a_batch() {
    let mut sink = Collect {
        stop_after_frames: Some(1),
        ..Collect::default()
    };
    let (_, result) = run_batched(
        vec![batch_read_step(Reply::Payload(batch_reply(&[
            (0, 10, 0x100, &[1]),
            (0, 20, 0x101, &[2]),
        ])))],
        100,
        &mut sink,
    );
    let summary = result.expect("capture");
    assert_eq!((summary.frames, summary.stop), (1, StopReason::Stopped));
    assert_eq!(sink.frames.len(), 1);
}

/// SIMULATED. A batched request may be answered in the single-message form, for a message the
/// compact frame cannot carry; it is handled like any other frame.
#[test]
fn a_single_message_answer_to_a_batched_read_is_accepted() {
    let mut sink = idle_stop();
    let (_, result) = run_batched(
        vec![
            batch_read_step(Reply::Payload(frame_reply(0, 10, 0x100, &[1]))),
            empty_batch_read(),
        ],
        100,
        &mut sink,
    );
    assert_eq!(result.expect("capture").frames, 1);
    assert_eq!(sink.frames[0].id, 0x100);
}

/// SIMULATED. A frame with no data at all (an indication) in a batch is not a frame.
#[test]
fn an_indication_in_a_batch_is_not_a_frame() {
    let mut sink = idle_stop();
    // count 1, then an RxFrame of timestamp 5 and empty data (tag 0x1A, length 0).
    let indication = vec![0x18, 0x01, 0x62, 0x04, 0x10, 0x05, 0x1A, 0x00];
    let (_, result) = run_batched(
        vec![
            batch_read_step(Reply::Payload(indication)),
            empty_batch_read(),
        ],
        100,
        &mut sink,
    );
    assert_eq!(result.expect("capture").frames, 0);
}

/// SIMULATED. A device that answers with more frames than were asked for is refused, and so is a
/// batch answering a read that asked for one message.
#[test]
fn a_batch_longer_than_asked_is_a_protocol_error() {
    let frames: Vec<(u32, u32, u32, &[u8])> = (0..33).map(|i| (0, i, 0x100, &[1u8][..])).collect();
    let mut sink = Collect::default();
    let (device, result) = run_batched(
        vec![batch_read_step(Reply::Payload(batch_reply(&frames)))],
        100,
        &mut sink,
    );
    assert!(matches!(result, Err(CoreError::Protocol { .. })));
    assert!(sink.frames.is_empty());
    // The close still runs.
    assert!(device.events().contains(&rpc(2, &CLOSE)));

    // When the device offers no batching the read asks for one message, so a batch is not in the contract.
    let device = Device::new(
        capture_script(vec![read_step(Reply::Payload(batch_reply(&[(
            0,
            1,
            0x100,
            &[1],
        )])))]),
        16,
    );
    let mut sink = Collect::default();
    let result = monitor(DeviceStream(device), &config(5), &timing(), &mut sink);
    assert!(matches!(result, Err(CoreError::Protocol { .. })));
}

/// SIMULATED. A revision 4 device that does not offer batching (`read_batch_max` absent or 0) is read
/// one message at a time, with no `max_messages` on the wire.
#[test]
fn without_a_batch_offer_the_read_is_the_single_message_read() {
    for caps in [
        CAPS_WIRE_4_SINGLE.as_slice(),
        CAPS_WIRE_4_ZERO_BATCH.as_slice(),
    ] {
        let mut script = opened_for_capture_with(caps);
        script.push(read_step(Reply::Payload(frame_reply(0, 10, 0x100, &[1]))));
        script.push(read_step(Reply::Payload(STATUS_EMPTY.to_vec())));
        script.extend(closing());
        let device = Device::new(script, 16);
        let mut sink = idle_stop();
        let summary =
            monitor(DeviceStream(device), &config(5), &timing(), &mut sink).expect("capture");
        assert_eq!(summary.frames, 1);
    }
}

/// SIMULATED. The single-message `read_messages` never batches, even on a revision 4 device that
/// offers it.
#[test]
fn the_single_read_does_not_batch_on_revision_4() {
    let mut script = opened();
    script[1] = ok(0, &CAPABILITIES, &CAPS_WIRE_4);
    script.push(message_reply());
    script.extend(closing());
    let device = Device::new(script, 16);
    assert_eq!(read_ok(&device).expect("read").len(), 1);
}

/// SIMULATED. The batch asked for is the device's limit, and no more than the wire holds.
#[test]
fn the_batch_asked_for_is_the_device_limit_capped_at_the_wire_limit() {
    // (Capabilities bytes, the Read request that must follow)
    let cases: [(Vec<u8>, Vec<u8>); 2] = [
        // read_batch_max 16.
        (
            vec![0x4A, 0x04, 0x08, 0x04, 0x78, 0x10],
            vec![0x32, 0x07, 0x08, 0x02, 0x10, 0xC8, 0x01, 0x18, 0x10],
        ),
        // read_batch_max 200 is above the 64 a response holds, so 64 is asked.
        (
            vec![0x4A, 0x05, 0x08, 0x04, 0x78, 0xC8, 0x01],
            vec![0x32, 0x07, 0x08, 0x02, 0x10, 0xC8, 0x01, 0x18, 0x40],
        ),
    ];
    for (caps, read) in cases {
        let mut script = opened_for_capture_with(&caps);
        script.push(Step::Rpc(5, read, Reply::Payload(STATUS_EMPTY.to_vec())));
        script.extend(closing());
        let device = Device::new(script, 16);
        let mut sink = idle_stop();
        monitor(DeviceStream(device), &config(5), &timing(), &mut sink).expect("capture");
    }
}

/// SIMULATED. The ring the adapter granted on Connect reaches the summary, and a device that does
/// not say leaves it 0.
#[test]
fn the_granted_receive_buffer_reaches_the_summary() {
    // Connect reply: id 2, rx_queue_bytes (field 13, tag 0x68) 65536.
    let granted = [0x10, 0x02, 0x68, 0x80, 0x80, 0x04];
    let mut script = opened_for_capture_with(&CAPS_WIRE_4);
    script[3] = ok(3, &CONNECT_BOTH, &granted);
    script.push(batch_read_step(Reply::Payload(STATUS_EMPTY.to_vec())));
    script.extend(closing());
    let mut sink = idle_stop();
    let summary = monitor(
        DeviceStream(Device::new(script, 16)),
        &config(5),
        &timing(),
        &mut sink,
    )
    .expect("capture");
    assert_eq!(summary.rx_queue_bytes, 65_536);

    let mut sink = idle_stop();
    let (_, result) = run_batched(vec![empty_batch_read()], 5, &mut sink);
    assert_eq!(result.expect("capture").rx_queue_bytes, 0);
}
