# J2534 review notes

Concerns about the OpenDIAG firmware and its J2534 driver, for review. None of them is verified on hardware.
Paths are relative to `opendiag-firmware/` unless noted.

Checked on 2026-11-17 against firmware commit `2be0495`, which includes the driver fix in `09ea89b` and the Linux
build in `2be0495`. Earlier numbering is kept so that existing references still resolve. Items marked **Corrected**
replace an earlier claim that the source does not support.

Status key: **Open** (needs a decision or a check), **Partly fixed**, **Corrected**, **Intent documented** (the code
states a reason, and the reason still needs sign-off), **Hardware check** (only a real adapter can settle it).

## Behaviour the firmware accepts that the SAE text does not allow

1. **CAN bit rates 50 kbit/s and 1 Mbit/s.** `main/j2534.c:1011-1012` accepts them. SAE J2534-1 §6.5.5 and Table 25
   limit CAN to 125, 250, and 500 kbit/s. The transport declares all five because the adapter accepts them.
   **Open.** Confirm that the rates are intended and that the CAN timing is validated at 50 kbit/s and 1 Mbit/s.
2. **K-Line bit rates 1200 to 15625 bit/s.** `main/kline_codec.h:267` and `:277` define `KLINE_BAUD_MIN` and
   `KLINE_BAUD_HW_MAX`. The comment at `:270-276` gives the reason: manufacturer-specific systems that a scan tool must
   reach use 12500 and 15625. The connect check is `main/j2534.c:1040`. **Intent documented.** Confirm the scope, and
   see item 20 for five-baud init.
3. **Driver accepts 1 or 2 pins for any protocol.** `driver/api.cpp:397` allows either count for every protocol. The
   firmware checks the exact count (`main/j2534.c:1050`), so the adapter is protected, but the driver's error is wrong.
   **Open** (driver fix). The driver's own Appendix A, item A5, records this as a deviation.

## Driver behaviour

4. **Messages lost on early ReadMsgs return.** **Partly fixed** by `09ea89b`. When a message is larger than the
   caller's buffer, the call now copies the messages already taken and counts the truncated copy
   (`driver/api.cpp:675-682`). Still open: two returns inside the same loop, `return status;` at `driver/api.cpp:667`
   and `return ERR_INVALID_MSG;` at `:670`, return without copying or counting the messages already collected, so
   those messages are lost from the firmware queue. The commit records that no test covers a truncated message that
   follows other messages.
5. **Legacy FIVE_BAUD destination capacity.** `legacy/legacy.cpp:1610` sets the destination capacity to 2 whatever the
   caller passed. **Open.** Affects the 04.04 shim only, not the 05.00 path.
6. **Corrected: echo is implemented.** An earlier version of these notes said `ECHO_PHYSICAL_CHANNEL_TX` was not
   implemented, citing `main/j2534.c:1211`. That line is the default case of an ISO 15765 `GET_CONFIG` switch, so the
   citation was wrong. The firmware stores loopback echo as `BUS_P_LOOPBACK` (`main/j2534.c:1259-1273`), and
   `echo_can` uses it (`:396-398`). **Open** in a different form: this pass did not check whether the driver maps
   `ECHO_PHYSICAL_CHANNEL_TX` to `BUS_P_LOOPBACK`. The transport never enables loopback, so `Frame.echo` is never set.
7. **DATA_RATE through SET_CONFIG accepts only some values.** Carried over from the earlier pass and not re-verified
   here. The transport does not use it.
8. **ReadMsgs timeout above 30000 ms rejected.** `driver/api.cpp:625` (in `PassThruReadMsgs`) returns an error. A second
   check at `driver/api.cpp:717` was not traced. The spec draft records the limit as a project choice. The transport
   splits longer waits into 30-second reads. **Intent documented** in the spec draft only.

## Reference notes that need correcting

9. **The spec draft is a secondary source, and it has errors.** `j2534_driver/docs/J2534-05.00-spec.md` describes
   itself as rebuilt from the SAE PDF and marked draft. It is **untracked** in `opendiag-firmware` (`git status`), so
   it is not in committed state. Item 6 shows one of its citations is wrong. **Open.** Cite the SAE PDF for
   requirements, and do not cite the draft's gap table until it is committed and corrected.
10. **Corrected: packing.** The firmware does not use `#pragma pack`. The driver's API header
    `j2534_driver/include/j2534.h:178-251` uses `#pragma pack(push, 1)`, which matches the SAE requirement for 1-byte
    packing. The transport's structs in `crates/transports/src/j2534/library.rs` are packed to match. No test in this
    repository checks field offsets. **Open** until one does, or until a DLL test checks them.
11. **Battery voltage reads.** The spec gives pin 16 for VBATT. The driver accepts any single pin
    (`driver/api.cpp:982-990`). The transport reads pin 16. **Hardware check.**
12. **FAST_INIT refused when checksum is disabled.** `main/j2534.c:1344-1345` returns `J2534_NOT_SUPPORTED`. The SAE
    text does not say this. The transport surfaces the error and does not work around it. **Open:** check whether the
    restriction is deliberate.
13. **Logical ISO 15765 needs the physical channel's ID width.** `main/j2534.c:1135-1137` rejects a logical channel
    whose ID width differs from the parent unless `CAN_ID_BOTH` is set. The transport sets both to the same width, so
    the rule is always met. **Open:** confirm the rule against SAE §7.3.7.5.
14. **Receive and transmit address mapping.** `main/j2534.c:1162` calls `isotp_config_default(remote, local)`, and
    `main/isotp.c:39` takes `(tx_id, rx_id)`. So the remote ID is the transmit ID and the local ID is the receive ID.
    This agrees with SAE §7.3.7.5 as read in this pass. **Hardware check** with a known ECU. A transposed pair would
    break every ISO-TP exchange without an obvious error.

## Channel data and timing (found while implementing the transport)

15. **Partial and break indications.** On an ISO 15765 channel, `main/j2534.c:737-738` enqueues a START indication that
    carries the partial assembly. Byte buses enqueue START and BREAK with no data (`main/j2534.c:817-823`). The
    transport drops START and BREAK and keeps error indications, so the service layer only sees complete messages
    (AD-6). **Open:** confirm that a START indication is never meant as a complete message.
16. **ISO 15765 padding error is not surfaced.** `main/j2534.c:753` sets `J2534_PADDING` (0x10) on a complete message
    when `padding_error` is set. The core `Frame` has no field for it, so the transport drops the flag. **Open:**
    decide whether a padding error should be a frame flag before the ISO-TP service depends on it.
17. **Timestamp ordering.** The firmware writes a 32-bit microsecond value into each message (`main/j2534.c:273`, read
    back at `:1624`). It does not say that timestamps are monotonic in queue order. The transport extends the counter
    using the host's elapsed time between deliveries to choose each wrap, so a small backward step is not counted as a
    wrap. This is correct only while each frame is returned within 35 minutes of arriving. The firmware holds received
    messages until the host reads them, so a slow reader can exceed that, and nothing in the transport detects it.
    **Open:** confirm the clock source, whether any path enqueues an older timestamp after a newer one, and whether the
    timestamp should be documented as the adapter clock rather than receipt time.
18. **FIVE_BAUD key bytes on `ERR_INIT_FAILED`.** `driver/api.cpp:1091` copies the key bytes to the caller on
    `ERR_INIT_FAILED`. The transport returns an error and discards them. **Open:** confirm the intended contract.
19. **Transmit queue depth.** The firmware advertises `tx_queue_messages = 1` (`main/j2534.c:1576`). Nothing in
    `j2534_driver/` reads that field, and this pass did not trace how a second `QueueMsgs` is handled while the first
    is pending. The transport returns whatever status the driver gives and does not retry. **Open:** confirm the queue
    behaviour on a channel with a message in flight.
20. **Five-baud sync range is narrower than the declared range.** `main/kline.c:577` uses
    `kline_sync_baud_from_edges` (`main/kline_codec.c:18-54`). That function accepts only rates within 6% of
    `KLINE_BAUD_MIN` to `KLINE_BAUD_MAX` (1200 to 10400), so about 1128 to 11024 bit/s. `connect` accepts up to 15625
    (`main/j2534.c:1040`), and the transport's profile declares 1200 to 15625 for both K-Line protocols. From the code,
    a five-baud init on a bus at 12500 or 15625 bit/s probably cannot sync. **Derived from the code, not run.**
    **Settled (OD-10, 2026-11-19):** five-baud init is refused outside 1128 to 11024 bit/s before any API call
    (`crates/transports/src/j2534/transport.rs`). The connect range stays 1200 to 15625 for fast init and plain connect.

## Bus framing and services (found while implementing Phase 6)

21. **Checksum ownership on K-Line and J1850.** With checksum enabled (the default), the firmware appends the checksum
    on transmit (`main/kline.c:1195-1204`), verifies it on receive and drops a bad frame (`main/kline.c:706-718`), then
    strips the last byte before delivery (`main/j2534.c:846-856`). The host sends and receives header plus data with no
    checksum, and `main/j2534.c:372-390` requires exactly that length. J1850 VPW and PWM always do the same with the CRC
    (`main/j1850_vpw.c:1135-1157`, `main/j1850_pwm.c:1061-1083`), and have no checksum-disabled option (`main/j2534.c:1003`).
    Checksum-disabled is K-Line only (`main/j2534.c:1035`, `:1088-1092`), and there the host sees the checksum.
    **Concern for review:** a bad checksum is dropped silently on the adapter, so the host never learns that a frame
    was corrupted. The link cannot report a CRC failure on the default path. The `Frame` doc in `crates/core` was
    corrected to match this (it had said the checksums were kept).
22. **PWM host message limit.** `main/j2534.c:356-358` refuses a PWM message over 10 bytes including the header. The
    J1850 link caps PWM payloads at 7 bytes and VPW at 8. **Concern:** a SAE-conformant ECU may send longer frames
    that the firmware cannot relay. Confirm against the firmware's J1850 frame limit (`J1850_MAX_FRAME` is 12 in
    `j1850_common.h:10`).
23. **J1850 physical request header `0x6C`** (priority 3, K and Y set, `j1850_common.h:26-28`). Unverified against a
    capture on the bus. **VERIFY.**
24. **StartCommunication reply has no address byte.** The fast-init parser expects exactly `C1 KB1 KB2`. The firmware
    uses the same rule for checksum-enabled fast init (`main/j2534.c:1522-1524`, `:1550-1556`). ISO 14230-2 is the
    source to check. The CLI parser uses the same rule and is a separate project, so it is not a dependency. **VERIFY**
    against a fast-init capture. The opendiag-cli notes record a reply of `C1 EF 8F`, which has not been checked here.
25. **KWP2000 values taken from common tools, not from ISO 14230-3.** The standard session is `0x81`. The
    ReadDiagnosticTroubleCodesByStatus request is `18 <status> FF 00`. Neither is confirmed against the standard text.
    **VERIFY** both. The DTC count byte is returned raw in 0x13, 0x17 and 0x18 and is not interpreted.
26. **UDS DID `0xF195` (ECU software version) name.** The naming of the `0xF18x`/`0xF19x` block varies between editions
    of ISO 14229-1 Annex C. The other three identifiers used (`0xF186`, `0xF190`, `0xF18C`) are not marked.
    **VERIFY** `0xF195`.
27. **OBD supported-PID chain bit.** The first brief said bit 31 chains to the next base. That is wrong. Bit 31 is PID
    `01`. The chain flag is PID `base+0x20`, the low bit of the last byte. The implementation follows the standard
    (`crates/services/src/obd.rs`), and the chain test uses it. The DTC bit layout (P/C/B/U from bits 7-6, second
    digit from bits 5-4) is checked by hand on five values. **VERIFY** the J1979 Table A formulas against the text.

## Not implemented in the transport (by design)

- `PassThruSetProgrammingVoltage` and pin-driver control. These change the adapter's output pins, so they go through
  preflight and `Authorized<T>` (AD-5) before they are exposed.
- Periodic messages, filters beyond pass-all, the ISO 15765 pad flag, and enabling loopback echo (item 6).
- J2610 (SCI). The manual says the adapter does not support it.
