# Android app: J2534 scope

**SCOPE ONLY, NOT IMPLEMENTED.** Written 2026-11-22. Nothing in the Android app speaks J2534 yet. This page records what J2534 would take on Android, what is known from the repositories, and what to decide before building it.

## 1. What J2534 is

SAE J2534 is a Windows API for pass-thru diagnostic and reprogramming. Software calls functions such as `PassThruOpen`, `PassThruConnect` and `PassThruReadMsgs`, and a vendor DLL does the bus work. The firmware manual says OpenDIAG is a J2534 device for Windows software, through `opendiag32.dll` (J2534-1 05.00) and `odg40432.dll` (04.04). A 32-bit application can load them; a 64-bit one cannot (`docs/manual.md`, "J2534 pass-thru on Windows").

## 2. Why the DLL cannot run on Android

- The J2534 API is a Windows DLL interface. Android apps have no way to load it.
- Third-party J2534 software (reprogramming tools for example) runs on a PC. It cannot run on the phone, so J2534 on Android would not run that software. It would only let OpenDIAG's own Android code act as a pass-thru client.

## 3. What the Android side could use instead

The firmware's J2534 core is driven by a protobuf interface, defined in `opendiag-firmware/protocol/j2534.proto`:

- 21 messages, 153 lines: `Connect`, `Filter`, `Queue`, `Periodic`, `Ioctl`, `Read`, `Select`, `Request`, `Capabilities` and others.
- Generated for C with nanopb, and for Python with `protoc`.
- The Windows driver in `opendiag-firmware/j2534_driver/` is the host side that uses it.

An Android client would need a Rust (or Kotlin) protobuf codec for the same messages, and a pass-thru state machine on top of it. The adapter goes into J2534 mode with `AT VIF PASSTHRU` on the ELM327 link (`docs/manual.md`, "Switching modes"), and goes back to ELM327 afterwards.

**Not yet verified:** whether the USB serial link carries these protobuf messages with a length prefix or some other framing, and what the adapter answers when it is switched into J2534 mode. The first step of the scope work is to read `j2534_driver/driver/` and the firmware's `j2534_wire.c`, and confirm the framing on paper before writing any Android code.

## 4. Risks

- **Writes and reprogramming.** J2534 can write to ECUs and erase them. Any Android path that can do this must go through the same preflight as the Rust core: `authorize_write`, identity checks, a refusal for a mismatched or unknown ECU, and an explicit confirmation. A `--yes`-style flag may skip the confirmation only, never the checks (`agent.md`, "Safety Context").
- **Mode switching.** Leaving the adapter in J2534 mode after an error would stop the ELM327 scan path. The app must return the adapter to ELM327 on every exit path, including a crash or a dropped connection.
- **Firmware findings.** `j2534_driver/docs/J2534-driver-review.md` lists findings against the native driver and the firmware J2534 core, including some rated High (wrong or unsafe state on a vehicle or ECU). Their status must be checked against the current code before the firmware path is relied on.
- **Evidence.** Host tests can check the codec and the state machine. They cannot show that the adapter, the bus timing or any ECU behaves correctly. Those need real hardware and authorization.

## 5. Options

1. **Keep ELM327 only (current).** Read-only diagnostics on Android. Safest, and enough for the PoC.
2. **Android speaks the firmware J2534 protobuf over USB.** The most direct route. It needs a codec, the state machine, the mode switch, and the preflight wiring. Large, and it changes write behaviour on the phone.
3. **Android talks to a PC bridge.** Keeps the DLL on a Windows host. Adds a second device and a network hop, and does not help a phone-only workflow.

**Recommendation:** option 1 for the PoC. Start option 2 only after the PoC is validated, the framing is confirmed on paper, and the firmware review findings are closed.

## 6. Decisions needed before building

- Whether J2534 on Android is needed at all, or whether the ELM327 path covers the use cases.
- Which J2534 messages the first version supports, and whether it is read-only at first (no `Queue` or `Ioctl` writes).
- Where the preflight runs for a J2534 write, given the phone is the only process involved.
