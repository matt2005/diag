# Desktop GUI: real-machine check (Phase 14, item 8)

Status (2026-12-03): **partly run, by the user, on the bench with no vehicle.** The window ran on a Windows 10 machine through the installed OpenDIAG x64 driver and a bench adapter; the ELM327 path and most read-only screens answered as designed. Nothing has run on a vehicle, and nothing else is approved. Moving this to Phase 14 does not authorize it. It is step 9 of Phase 12 (`plans/2026-12-02-phase-12-desktop-gui-follows-android.md`).

Observed 2026-12-10 (desktop label, no adapter attached, Windows 10): the v0.1.14 x64 package from the release, SHA-256 matched `SHA256SUMS`, started, answered (`Responding`), and its window showed every heading, label and button filled from the strings object, with the J2534 list showing "OpenDIAG (J2534 05.00, 64-bit)" from the registry. It was closed afterwards; no button was clicked and nothing was sent to an adapter. **The Linux x86_64 window was not run:** in WSL Debian it fails to start because `libwebkit2gtk-4.1`, `libsoup-3.0` and `libjavascriptcoregtk-4.1` are not installed (the package README lists WebKitGTK 4.1 and GTK 3 as requirements).

The window's results below are user reports, not runs I observed; the records and the reasoning are in `plans/2026-12-02-phase-12-step-1-findings.md`. Each stage states what it settles. Record for every run: the date, the package SHA-256, the machine, the adapter, the evidence label, and what was sent.

Evidence labels: **desktop** (the window ran, no adapter), **bench** (an OpenDIAG adapter on the bench, no vehicle), **vehicle** (a named vehicle). A result at one label says nothing about the next.

## Results so far (user reports, 2026-12-03; bench label, no vehicle)

| Item | Result |
|---|---|
| Stage 1.1 the exe starts | Yes, once `WebView2Loader.dll` was beside it |
| Stage 1 and 2: the adapter list | The J2534 list fills `OpenDIAG` by itself, and a 32-bit entry shows greyed out with its reason |
| J2534 Adapter info (x64 driver, 05.00) | Works with the device name `OpenDIAG`. The first try failed with `ERR_OPEN_FAILED` (0x22) because the list filled the registry key as the name; fixed in the app |
| J2534 Read voltage (05.00 driver) | Works |
| J2534 with the 04.04 shim `odg40464.dll` | First `GetProcAddress failed` (the app's loader demanded two 05.00-only exports; fixed), then the library loads and opens the adapter and the app refuses it at the identity gate because its API text is `04.04` (decision OD-5: 05.00 only). The list now greys out 04.04 entries with that reason (built into the current package, not yet seen in the window) |
| ELM327 Adapter info and Read voltage | Work |
| ELM327 `COM5 is missing or busy` | Seen once; it worked after an unplug and replug. Not reproduced, cause unknown. An earlier "COM port left connected" report went away once the J2534 device name was right; cause not confirmed |
| Terminal | `ATRV` answered `0.3V` (no supply on the bench). `0100` ended in `?` before the firmware fix below |
| DID read with empty fields | "request ID needs a hex value" in the status line, as designed |
| Trouble codes, current data, find ECUs, scan, no vehicle | Every request ended in the adapter's `?` until the firmware was fixed. With the fixed firmware (`UNABLE TO CONNECT` instead of `?`, flashed 2026-12-03) the window showed `adapter refused the request (status 0x00): UNABLE TO CONNECT after 03`. The shared text now reads "no vehicle answered: the adapter's protocol search found nothing (UNABLE TO CONNECT after 03)"; that wording is built into the current package and has not been reported yet |
| Everything else in stages 3 and 4 | Not run. With no vehicle these actions cannot return data: the adapter searches every protocol and finds nothing, so they need a vehicle or a CAN bus whose nodes acknowledge frames |

## What to run

`opencardev-desktop-0.1.0-windows-x64.zip` from `build/docker/` (or the Linux tar.gz). Check `SHA256SUMS` against the file. Keep `WebView2Loader.dll` beside the exe. The package is unsigned, so Windows may warn.

## Stage 1: the window, no adapter (label: desktop)

No approval needed beyond running the program. Nothing is sent to any device.

1. The exe starts. The window title says "(read-only)", the top bar shows the Read-only mark, and the Adapter screen opens with its read-only line. If it reports a missing DLL, note the exact text.
2. With **J2534 driver** selected, the adapter list fills on start. Without the x64 driver installed it shows the registered entries greyed out with their reason, or "No J2534 devices are registered."
3. Switch to **ELM327 serial**. The list shows the OpenDIAG serial ports, or says none were found. Neither case hangs.
4. Terminal screen (left rail), ELM327 selected: type `ATRV`. No sentence shows, and "Review send" enables. Type `04`. The allow-list sentence shows and the button stays off. Clear the box: the button is off and no sentence shows.
5. Read screen, DID section, empty fields, "Review read": a typed error appears in the status line in the Output pane (the shared parser's text). No dialog opens.
6. Press Escape in an open dialog, if one opens: it is a cancel, nothing is sent.
7. Note any screen or section that does not respond, and the browser-console text if you can open it (it is a WebView2 window, so right-click and Inspect may be off).

Settles: the page's script runs, the command names match, the IPC argument names, the CSP does not block the page.

## Stage 2: the x64 driver, no adapter attached (label: desktop)

Needs your approval: `install-x64.cmd` writes `HKLM\SOFTWARE\PassThruSupport.*` keys and needs an administrator prompt. The package is `opendiag-j2534-driver-windows-x64.zip` from the firmware repo's `build/j2534-dist/windows/` (SHA-256 `e0ec3b87...1503`). Nothing in it has run on Windows yet (firmware plan, step F8).

1. Install, then restart the window. The list shows OpenDIAG entries as usable, 05.00 first. A 32-bit driver, if any, is greyed out with its reason.
2. Choose one: the driver path and device fill in by themselves.
3. "Adapter info" with no adapter attached: the driver loads or fails, and the failure text is the shared wording. Record which.
4. Uninstall with `uninstall-x64.cmd` if you want to leave the machine as it was.

Settles: the 64-bit registry view, the x64 driver loading in the 64-bit program, the identity gate's refusal text.

## Stage 3: the bench adapter, no vehicle (label: bench)

Needs your approval for each adapter and each action. Query the adapter's current mode first (workspace rule): do not assume ELM327 or J2534.

1. ELM327 serial: "Adapter info" and "Read voltage". Compare with the CLI's output for the same adapter (`opencardev` `adapters`, `voltage --transport elm327`). The text must match the CLI's for the same reply.
2. J2534: "Adapter info" and "Read voltage" through the x64 driver. Pin 16 should read what the CLI reads.
3. DID read, current data, trouble codes, find ECUs, scan and terminal on the bench with no ECU: on an adapter with no vehicle and the protocol unset, expect "UNABLE TO CONNECT after <request>" from firmware v1.0.5-6 or later (earlier firmware answered "?"); "no reply" or "No ECU answered" only come when a protocol is set or a bus answers. It must not hang. Each shows its dialog first; cancel at least one and confirm that nothing was sent.
4. Press a send, then press another while it runs: the second must say the adapter is busy.

5. CAN monitor on the bench (label: bench), on a firmware whose Connect accepts the listen-only bit (wire 4 only; update older firmware). With the adapter's CAN pins on a bench CAN source or a second adapter that transmits, and no vehicle: review a capture of 5 seconds and 100 frames, confirm, and compare the window's lines with `opencardev monitor --transport elm327 --seconds 5 --frames 100` on the same source. The two must show the same lines for the same frames. Check that a second CAN node on the bench sees no acknowledgement from this adapter (it is listen-only), that the saved log opens in can-utils or SavvyCAN, and that the adapter answers ELM327 commands again after the port is closed. Record the highest frame rate that shows no "frames were lost" line.

Settles: the real serial port and driver paths, timeouts on a silent bus, the cancel and busy behaviour.

## Stage 4: a named vehicle, read-only (label: vehicle)

Only after Phase 14 items 3 and 4 have passed on the same adapter, with a named vehicle and a written approval under OD-14 (read-only UDS and OBD; no mode 04, 06 or KWP reads, no writes, no pin or voltage control, no programming).

1. Current data and trouble codes (stored, then pending) on the vehicle. Compare with the Android app and the CLI where each supports it.
2. DID read of one known identifier from one known ECU. Find ECUs and scan only with the vehicle's own request and reply IDs.
3. Nothing is cleared at any point: the window has no such button, and the terminal refuses mode 04.

Settles: real replies through the shared decoders, per-ECU failures, and the dialogs' wording with a real adapter.

## Out of scope

Signing, an installer, the Linux J2534 path (there is none in the window), and any write path.
