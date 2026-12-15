# Diagnostic scripts

A diagnostic script is a reviewed, bounded flow of read requests, written in YAML. It is data,
not code: a script cannot compute a request from a reply, and it cannot send any service except
the three below. Nothing in a script is sent until the review has been shown and confirmed.

Status: the format, the review and the runner are built and tested with simulated replies. No
script has been run on a car. A candidate script is a hypothesis until a capture confirms it.

## Commands

```sh
opencardev script check routes/zafira.yaml
opencardev script run routes/zafira.yaml --driver <path> --device <name> --bus can11 \
    --bitrate 500000 --evidence bench
```

`script check` reads the file, checks it against the rules below, and prints the review: every
request the script can send, the condition that selects each one, the worst case and the cap. It
connects to nothing.

`script run` prints the same review, then the plan (device, bus, every ECU the flow addresses, and
the worst case), and asks. `--yes` skips the question only. A declined plan connects nothing. The
flow then runs one request at a time, and each event is printed: the reply bytes, a decoded value
with its equation and status, a branch and the condition behind it, the stop that ended the run.

`--evidence` is required. It is `bench` or `vehicle`, and it goes into the run's record with the
script name, the device and the file's fingerprint. Scripts run over J2534 only. The ELM327 serial
port is not a script transport yet.

## File format

```yaml
schema: opendiag-script/1
name: zafira-b-dpf-candidates
licence: GPL-3.0-only
source: "community list, 2026-12-15; not verified"
bus: can-500000
limits:
  max_requests: 20        # the most requests one run may send; 1 to 50, default 20
  max_repeat_nesting: 1   # 0 to 2, default 1
timing:                   # optional; the defaults are the services' defaults
  p2_ms: 1000
  p2_star_ms: 5000
  max_pending: 10
vars:
  fill: null              # declared, not yet set
flow:
  - step: dpf-fill-22
    request_id: 0x7E0
    reply_id: 0x7E8
    request: [0x22, 0x32, 0x75]
    status: unverified
    decode:
      - name: fill
        equation: "b[3] * 200 / 255"
        unit: "%"
    save: { fill: "b[3]" }
    evidence: "community list; not confirmed on any car"
  - if: "last.negative"
    then:
      - step: gm-soot
        request_id: 0x7E0
        reply_id: 0x5E8
        request: [0xAA, 0x01, 0x29]
        status: unverified
        evidence: "community list; GM enhanced, not verified"
    else:
      - stop: "mode 22 answered; GM enhanced step skipped"
```

Every key is checked. An unknown key is refused.

### Requests

- `request_id` and `reply_id` are 11-bit identifiers (`0x000` to `0x7FF`), and they differ. Each
  may be written as a number or as text such as `"0x7E0"`.
- `request` is the UDS payload: from 1 to 7 bytes, without the ISO-TP length byte, which the link
  adds. A payload that starts with a length byte is refused, because its first byte is not a
  service.
- The service must be one of `0x22` (ReadDataByIdentifier), `0x3E` (TesterPresent) or `0xAA` (the
  GM enhanced read, shown in every review as "GM enhanced, not verified"). A write-class service
  is refused when the file is read, so it is never sent. The list is the one in
  `opencardev-services` (`WRITE_CLASS_SERVICES`), shared with the rest of the program.
- `status` is `unverified` (the default) or `confirmed`. The review shows it with every request.
- `evidence` is required on every step.
- `stop_on_timeout: true` ends the run when this step gets no reply. Without it, a timeout moves on.

### Nodes

Each node has exactly one kind key.

| Node | Meaning |
|---|---|
| `step` | One request. Optional `decode` (a named value with its equation and unit) and `save` (a variable set from an equation). |
| `if` / `then` / `else` | Runs `then` when the condition holds, otherwise `else` if it is given. |
| `repeat` / `body` / `until` / `max` | Runs `body`, then tests `until`. Runs at least once and at most `max` times (1 to 50). A `max` is required. |
| `set` / `to` | Sets a declared variable from an equation. |
| `stop` | Ends the run with the given reason. |

Repeats may nest up to `limits.max_repeat_nesting`.

### Expressions

- An **equation** is numbers (decimal or `0x`), `b[n]`, variables, `+ - * /`, parentheses and
  unary minus.
- `b[n]` is byte `n` of the last step's positive reply, counted from the service byte: in
  `62 32 75 64`, `b[0]` is `0x62` and `b[3]` is `0x64`.
- A **condition** is an equation that may also compare (`== != < <= > >=`), combine with `and`,
  `or`, `not`, and test `last.reply`, `last.negative` and `last.timeout` for the last step.
- There are no functions.
- Variables must be declared in `vars`. A declared variable with no value (`null`) cannot be read
  yet; reading it stops the run.

### What is checked when the file is read

A script that breaks any of these is refused, with its line where the parser has one, and nothing
is sent:

- the schema, the required text keys, the bus (`can-<bit/s>`, from 10000 to 1000000), and each
  limit and timing value in range;
- every request: identifiers, length, service, status and evidence;
- every expression: syntax, comparisons only in conditions, declared variables only;
- every repeat: a `max` from 1 to 50, and nesting within the limit;
- names: steps and repeats are unique, and variables are plain names;
- reachability: a node after an unconditional `stop` is refused, so the review shows only requests
  that can be sent;
- the worst case: a branch counts its larger side, a repeat counts its body `max` times. A worst
  case above 50 is refused.

## Runs

- Each request is sent only after the cap check. When the next request would pass
  `limits.max_requests`, the run stops with the cap line.
- A negative response and a timeout do not stop a run by themselves. The flow branches on them.
- A run stops at a `stop` node, a link failure, a positive reply from a write-class service, an
  equation or condition that cannot be evaluated (division by zero, an index past the reply, a
  variable with no value, `b[n]` with no reply), or a step with `stop_on_timeout` that gets no
  reply.
- A condition that reads `b[n]` after a step with no positive reply stops the run. Test
  `last.reply` first.

## Desktop window: Utilities page

The desktop window has a **Utilities** screen. Its **Script** tab reviews a `.yaml` file and runs it
through the same steps as the CLI: the window reads the file you choose, sends its text to the
backend, shows the review, then the plan, and runs only the text it showed you after you confirm.
The device is the J2534 adapter chosen on the Adapter screen. The bus is the script's own; the window
does not ask for one.

- **Review script** shows the review and sends nothing.
- **Review run** shows the plan. **Confirm** runs it; **Cancel** connects nothing.
- **Evidence** is required, as on the command line.
- **Record folder** is where the run record is written, as `script-run-<time>.txt`. It starts as the
  debug log's folder. An empty folder keeps no record. If the record cannot be written, the failure
  is the last line of the result, after the trace.

Its **DBC file** tab reads a `.dbc` file and shows its message and signal counts and any statements
the reader did not read. It sends nothing. **Use in Monitor** makes Monitor decode frames with that
file for this session. Monitor shows which file it decodes with, or that none is loaded. **Stop using
it in Monitor** clears it. A DBC file is not kept after the window closes.

## Android: Utilities page

The phone has a fifth tab, **Utilities**, with the same two tabs. The phone's rules differ from the
desktop's in these ways:

- A script runs over the adapter's J2534 session, on one ECU only. A logical channel takes one
  receive ID, so a script that addresses more than one ECU is refused before the adapter is switched.
  The desktop's raw CAN session has no such limit.
- The plan is shown before the adapter is opened. The identity check and the capability check run
  when the run opens its session, before anything is sent, so a refused adapter sends nothing.
- The run record is written to the app's storage beside the monitor logs, as `script-run-<time>.txt`.
- The DBC file is used by Monitor for the session, as on the desktop, and Monitor shows which file it
  decodes with.

Every line on the page is worded in Rust, the same words as the desktop and the CLI, except the
labels and buttons.

## Not verified

- No script has run on an adapter or a car. The runner is tested with simulated replies, and the
  J2534 session path is not tested by simulation.
- The community DPF requests in the example are candidates. Their bytes, equations and reply IDs
  are not confirmed for any vehicle, and a decoded value is never a fact about the car on its own.
- The GM enhanced read (`0xAA`) is not verified on any ECU.
- The phone's Utilities page has not run on a phone or with an adapter. Its pseudo-locale check
  (`en-XA`, every Rust line accented and in brackets) is still to do on a device.
