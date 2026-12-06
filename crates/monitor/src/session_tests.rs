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
use crate::sink::{Capture, run_capture};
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
            ok(0, &CAPABILITIES, &CAPS_WIRE_3),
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
    let good = response_frame(0, 1, &CAPS_WIRE_3);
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
                Reply::Dropped(CAPS_WIRE_3.to_vec()),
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
        vec![switch(), ok(0, &CAPABILITIES, &CAPS_WIRE_4)],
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
        let device = Device::new(vec![switch(), ok(0, &CAPABILITIES, &CAPS_WIRE_4)], 8);
        assert!(matches!(
            read_ok(&device),
            Err(CoreError::Unsupported { .. })
        ));
        assert_eq!(device.events().len(), 3);
    }
}

#[test]
fn the_pinned_revision_is_the_one_the_transports_profile_is_for() {
    assert_eq!(
        WIRE_REVISION,
        opencardev_transports::opendiag_fw::PROFILE_WIRE_REVISION
    );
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
    };
    let (mut screen, mut log) = (Vec::new(), Vec::new());
    let summary = run_capture(
        DeviceStream(device),
        &capture,
        &timing(),
        &mut |line| screen.push(line.to_owned()),
        &mut |line| log.push(line.to_owned()),
        &mut || true,
    )
    .expect("capture");
    assert_eq!(summary.frames, 2);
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
    let device = Device::new(vec![switch(), ok(0, &CAPABILITIES, &CAPS_WIRE_4)], 8);
    let capture = Capture {
        program: "0.1.1",
        adapter: "COM5",
        config: config(2),
        evidence: Evidence::NotStated,
        format: LogFormat::Csv,
    };
    let mut log = Vec::new();
    let result = run_capture(
        DeviceStream(device),
        &capture,
        &timing(),
        &mut |_| {},
        &mut |line| log.push(line.to_owned()),
        &mut || true,
    );
    assert!(matches!(result, Err(CoreError::Unsupported { .. })));
    assert!(
        log.last()
            .unwrap()
            .starts_with("# capture failed: not supported:")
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
