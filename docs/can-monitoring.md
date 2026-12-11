# CAN monitoring

Passive listening to a CAN bus through the OpenDIAG adapter, with a log. It is in the command line
(`opencardev monitor`), the desktop window ("CAN monitor") and the Android app ("CAN monitor"). All three call the
same Rust crate, `opencardev-monitor` (`crates/monitor`): the wire session, the checks on what you typed, every line
of the screen and the log, and the closing summary. The frontends open the serial port or the USB pipe and show
what Rust returns.

Status: **simulated and JVM only**. Nothing here has run against an adapter, on a bench or on a vehicle. The plan is
`plans/2026-12-06-opencardev-diag-can-monitoring.md` in the workspace.

## What it does to the adapter

1. `ATI` must answer `ELM327`: the adapter says for itself that it is in ELM327 mode now. Nothing is assumed from an
   earlier session. The command line and the window have already done this when they open the port; the capture asks
   again whichever frontend opened it, and an adapter left in another mode, or one that is not an ELM327, is refused with
   `ATI` the only byte sent. (The Android "J2534 read" now starts the same way; before this change it did not ask.)
2. `AT VIF PASSTHRU` switches the adapter to its J2534 binary link and must answer `OK`.
3. `Capabilities` must report **wire revision 4** (exactly that one, not a range). Any other revision, or no
   answer, stops here: revision 3 and older firmware is not supported (update the adapter), and a firmware at another
   revision may give the listen-only flag another meaning, so it never gets a Connect. With `read_batch_max` above 1
   the capture reads in batches (see Limits); with `read_batch_max` 0, 1 or absent it reads one frame per `Read` and
   sends no `max_messages`.
4. `Open`, then `Connect` on CAN (pins 6 and 14) with `J2534_CONNECT_LISTEN_ONLY` and `CAN_ID_BOTH`, then a pass
   filter for 11-bit frames and one for 29-bit frames (a zero mask).
5. `Read` in a loop, 200 ms at a time, until the frame limit, the time limit or a stop.
6. `Disconnect` and `Close`, also after a failure. The adapter returns to ELM327 mode when the port closes.

In listen-only mode the adapter does not acknowledge frames, send error frames or transmit, and its CAN transceiver
is held silent (`opendiag-firmware/main/can_bus.c`). No other request can be built: the allow-list
(`check_allowed`) refuses a Connect without the listen-only bit, a block filter, and every RPC outside the read-only
set, and the wire crate has no request that transmits.

Bench only until written OD-14 approval. A silent adapter on a vehicle's OBD-II CAN pins is still a vehicle
connection. The plan, the confirmation and the log header all say so.

## Command line

```
opencardev monitor --transport elm327 [--port <name>] [--bitrate <bps>] [--seconds <n>]
                   [--frames <n>] [--out <file>] [--format <candump|csv>]
                   [--evidence <bench|vehicle>] [--yes]
```

- `--bitrate`: 50000, 125000, 250000, 500000 (default) or 1000000.
- `--seconds` (default 10, at most 3600) and `--frames` (default 2000, at most 100000): the capture ends at
  whichever comes first. Both are always set, so a capture cannot run without end. Giving `--seconds` alone is a
  *timed* capture: it listens for that many seconds, because the frame limit then becomes 100000 (give `--frames` too
  to keep a lower one). The desktop and Android forms follow the same rule with an empty frames field.
- `--out`: a new file. An existing file is never overwritten; the command stops before touching the adapter.
- `--format`: `candump` (default) or `csv`.
- `--evidence`: what you say the capture is. Without it the header says `not stated`. The program never decides this.
- It prints the plan and asks `Proceed? [y/N]`. `--yes` skips the question only.
- A J2534 driver is not accepted (`--transport j2534` is a usage error): the monitor runs over the serial port,
  the one path the CLI, the window and the phone share.

## Desktop window

The "CAN monitor" section takes the same fields as text. "Review capture" shows the plan and the notice; "Confirm"
runs it. The window waits until the capture ends, then shows the frames and the summary. "Stop capture" (under Output, enabled
only while something runs) ends a capture at its next frame or quiet read; the adapter's channel is closed and the
frames seen so far are shown, with a summary that says it was stopped by the user. "Save to file" writes the log with
the same rules as `--out`. Stop is the only call the window accepts while a capture runs.

## Android app

The "CAN monitor" section takes the same fields, two choices (what the capture is, the log format) and a Start button
that opens the confirmation. While it runs the newest 500 lines are shown, refreshed four times a second, and a Stop
button ends it at the next frame or quiet read. The log file, with every frame, is written to the app's own folder
(`Android/data/org.opendiag.app/files/monitor-<time>.log`); a name that already exists is refused, never overwritten.

## What the screen and the log look like

Screen (time since the first frame, ID, length, data):

```
  0.000000  7E8       [8]  41 0C 1A F8 00 00 00 00
  0.001500  18DB33F1  [3]  01 02 03
-- frames were lost here: the adapter's buffer overflowed --
  0.250010  7E8       [8]  41 0D 3C 00 00 00 00 00
```

29-bit IDs print as eight hex digits. The `candump` log is the layout of can-utils `candump -L`, which can-utils and
SavvyCAN read (not tried here: the bench checklists have the step). Drop the `#` lines with `grep -v '^#'` for a
tool that does not accept comments:

```
# OpenCarDev-Diag CAN monitor log
# program: opencardev 0.1.1
# adapter: COM5 (ELM327 v1.5)
# mode: J2534 listen-only; the adapter did not acknowledge or transmit
# bus: CAN, 11-bit and 29-bit IDs, 500000 bit/s
# evidence: bench
# limits: 2000 frames or 10 seconds
# started: 2026-12-06T12:34:56Z
# times: seconds since the first frame, from the adapter's clock
(0.000000) can0 7E8#410C1AF800000000
```

`csv` has the same header, then `time_s,id,extended,length,data`. Times come from the adapter's 32-bit microsecond
clock, followed across its wraps; the host's clock is used only for the `started` line. A failed capture writes
`# capture failed: <message id> <parameters>` as its last line, for example `# capture failed: failure.timeout`, so a log
never looks like a complete empty capture. The line is the message's id and raw parameters, not the English the user
saw, so a log reads the same in any language.

## Limits

- Only revision 4 firmware is supported; revision 3 and older is refused (update the adapter). A revision 3 firmware
  answered one frame per `Read` with an 8 KiB receive buffer, and a vehicle capture at 500 kbit/s lost about 8%
  (evidence: vehicle, one log, before revision 3 was dropped). A revision 4 firmware answers up to `read_batch_max`
  frames (32) per `Read` from a ring of its own per channel (a fixed 32 KiB for a CAN channel, halving down to 8 KiB
  only if the adapter cannot allocate it; the size granted is reported on connect and stated in the capture summary). The capture asks for a batch only when `read_batch_max` is above 1 (a revision 4 device may report 0 or 1,
  meaning no batching, and then gets `max_messages` 0), and stops in the middle of a batch at the frame limit or a stop request
  without delivering the rest. The adapter still reports a loss, the capture marks it on the frame after the gap
  (the line above, `Summary::lost`) and its summary says the capture is not complete. How busy a bus can be before
  that happens is not known for either revision: it needs a bench run, and nothing here has run against a revision 4
  adapter.
- Frames with a remote-transmission flag or more than 8 data bytes are dropped by the firmware, and the adapter's
  start, break and error indications are skipped (they carry no frame).
- Time is the adapter's, relative to the first frame. There is no wall-clock stamp per frame.
- CAN only, on the OBD-II connector pins. The auxiliary CAN port needs the firmware's `canport aux` shell command
  first, which the app does not send.
- A firmware whose Connect rejects the listen-only bit fails at Connect with the adapter's refusal; the channel is closed
  and the log says `capture failed`. Which firmware build an adapter runs is not recorded in this repository.
- Over the J2534 DLL (`--driver`) there is no monitor yet; see the plan.
