# Phase 12: Desktop GUI plan

**Update 2026-12-02:** this draft predates the Android app. It is revised by `plans/2026-12-02-phase-12-desktop-gui-follows-android.md`, which makes the desktop follow Android's screens, read-only contract and Rust reuse, and reopens the Compose Multiplatform question (section 3). Where the two differ, the newer plan governs. Still a plan: nothing is built and the framework is not chosen.

**DRAFT PLAN, NOT A DECISION.** Written 2026-11-22. Nothing here is built. Every recommendation below is a proposal for the user to accept or change. No code, hardware, driver, or vehicle was touched to write it. The evidence is the repository docs and source (cited inline), plus a BMAD party-mode panel discussion (section 9), which is opinion, not measurement.

## 1. Where this stands

Facts read from the repo, not assumed:

- Phase 12 in `docs/plan-opencardev-diag.md` is one line: "Framework undecided (OD-4). Later."
- OD-4 is **partly settled** (2026-11-21): the GUI drives only the OpenDIAG adapter, through the OpenDIAG J2534 driver built for x64. It loads no third-party driver. The i686 WebView2 worry in the spine's old OD-4 text no longer applies. **The framework is still open.** AD-11 was amended to allow an x86_64 artifact that loads only the OpenDIAG driver. The CLI stays i686.
- The x64 driver is not upstream. The firmware repo is unchanged. A scratch copy of `j2534_driver/` compiled and linked for x86_64 with four changes (compile and link only, never run, not registered). Until the firmware owner takes the patch, the GUI needs a local x64 build from a pinned firmware commit, as for OD-11. On Linux the GUI loads `libopendiag.so` the same way (OD-11 interim).
- The spine's Deferred section names "Tauri or Compose Multiplatform, or a later choice". It says the GUI sits in an adapter and changes no core contract.
- Bound rules: AD-1 (no platform or UI crate in core, link, services; `tools/docker/check-core-deps.sh`), AD-2 (Transport port is the only path to hardware), AD-4 (a session owns its transport), AD-5 (a write needs `Authorized<T>` from `authorize_write`), AD-10 (all builds and tests in Docker from WSL), AD-11, AD-12 (public registries only; the spine names Cargo and Gradle only).
- Existing adapters the GUI reuses: `opencardev-transports` (`J2534Transport<Library>`, `Library::load`, `opendiag_capabilities()`), and the CLI's four commands: `adapters`, `voltage`, `scan`, `read-did` (`crates/cli/src/args.rs`, `commands.rs`, `adapters.rs`). Correction (2026-11-30, Phase 10): a frontend does not choose the profile. `J2534Transport::open` always starts with the empty set, and the OpenDIAG profile is declared only through `opendiag_fw::open`, after the identity check, so the GUI opens its transport that way too. The CLI has its own `Confirm` and `Plan` (`confirm.rs`), not `Interaction` or `authorize_write`, acceptable only while every command is read-only (plan, Phase 8).
- Android structure for comparison (`docs/phase-11-android.md`): the UI layer is thin, a worker thread calls Rust, Rust owns timing and framing, a dedicated crate holds the platform glue, and no platform crate enters the core.
- Evidence status: none of the four CLI commands has run against a real driver or adapter. They are covered by fakes and a firmware-peer loopback (simulated).

## 2. Recommendation (OD-4, framework)

**Recommended: Tauri 2, with a Rust backend crate `crates/gui` and a plain HTML, CSS and TypeScript-free (vanilla JS) frontend, targeting `x86_64-pc-windows-gnu` and `x86_64-unknown-linux-gnu`.**

Reasons tied to this project:

1. **Rust core, no bridge.** The backend is ordinary Rust that depends on `opencardev-core`, `link`, `services` and `transports` directly. No FFI layer like Android's, so AD-9 does not apply and no second type system is introduced.
2. **The webview cannot touch hardware.** The only way from the UI to the adapter is a small, explicit list of Tauri commands. The allowlist is the enforcement point for "no write screen in the first slice" (section 5), and it is testable.
3. **x64 fits.** OD-4 already moved the GUI to x64 with the OpenDIAG driver only, which removes the i686 WebView2 problem that made Tauri doubtful.
4. **Confirmation UI.** A modal that shows bus, ECU IDs, action and identity status is natural in HTML, and easier to make accessible than an immediate-mode canvas.
5. **AD-1 is easy to hold.** The GUI crate is a leaf. `check-core-deps.sh` already fails if a UI crate leaks into core.

**Risks the panel did not dismiss, all unverified:**

- Tauri's Windows target is MSVC in practice. Whether it builds and runs for `x86_64-pc-windows-gnu` in the Docker image (AD-10) is unverified. If it does not, the options are `cargo-xwin` cross-compiling to MSVC in Docker (adds a toolchain and an MSVC SDK licence step) or falling back to egui.
- Linux needs `webkit2gtk` and `libgtk` packages in the image. WebView2 on Windows is a runtime install the user may lack.
- A frontend toolchain would bring npm, and AD-12 names only Cargo and Gradle. The plan avoids npm by using a vanilla frontend with no bundler, so no AD-12 change is needed. If the user wants a framework (React, Svelte), that is a new rule to write first.
- Tauri and webview crates bring a large dependency tree. Licences must be checked against GPL-3.0-only (OD-1) before the first dependency lands.

**Step 1 below is a spike that must pass before anything else.** If the spike fails, the recommendation flips to egui (section 3) without further debate.

## 3. Alternatives rejected

| Option | Verdict | Reasons |
| --- | --- | --- |
| **egui / eframe** (pure Rust) | Runner-up, **fallback** | Best fit for AD-10 and the x86_64-gnu toolchain: no webview, one language, one binary, no JS. Lost because it has weak screen-reader and keyboard accessibility, its text and dialog widgets are poorer for a confirmation that shows a vehicle label and ECU list, and styling a safety prompt that users must read carefully is harder. It wins only if the Tauri spike fails. |
| **Qt** (via `cxx-qt` or `qmetaobject`, or C++) | Rejected | Mature and accessible, but it adds C++ and the Qt toolchain to a Docker build that is currently Rust-only, and cross-compiling Qt to Windows from Debian is a project of its own. The Rust-to-Qt binding is a second type boundary that the project does not need. Licence (LGPL or GPL, GPL-3.0-only compatible) is workable but must be audited. |
| **Local web UI** (a Rust HTTP server plus the user's browser) | Rejected | A localhost port that can drive a vehicle bus is exposed to any page in the browser (CSRF, DNS rebinding) and to other local users. Mitigating that (random token, origin checks, bind to loopback) rebuilds what Tauri's IPC already gives. Confirmation also moves out of an app the user installed into a browser tab. |
| **Compose Multiplatform** (named in the spine) | Rejected | Would put the desktop UI in Kotlin and force the UniFFI bridge (AD-9) and a JVM on the desktop, to reuse code with an Android app that is not built yet. Revisit only if the Android app ships first and sharing UI becomes worth more than a thin Rust-only desktop. |

## 4. Scope of the first slice (read-only)

Same four capabilities as the CLI, against the same driver path, nothing more:

| Screen | CLI equivalent | Backend call | Notes |
| --- | --- | --- | --- |
| Adapters | `adapters` | `adapters::list()` | Reads the Windows registry, loads no driver. On Linux the CLI says it cannot enumerate (`adapters_platform.rs`). The GUI shows that message, never an empty list, which would read as "none installed". |
| Voltage | `voltage` | `battery_voltage_mv` | Driver path and device name. Sends nothing to an ECU. |
| Scan | `scan` | TesterPresent (0x3E 0x00) to listed IDs | Probes only the IDs given. No sweep, no discovery (plan, Phase 8 decision 2026-11-22). |
| Read DID | `read-did` | ReadDataByIdentifier (0x22) to one ECU | Read-only, one DID. |

Driver path: the user supplies the library path and device name (`--driver`, `--device` in the CLI). Windows: the local x64 OpenDIAG driver DLL. Linux: `libopendiag.so`. The GUI never builds, vendors or downloads the driver (AD-12).

Out of scope for this slice, stated so nobody adds them by accident:

- Any write: clear DTCs (mode 04), UDS write services, reset, flash, erase, pin or voltage control, programming. No write screen exists (section 5).
- Third-party J2534 drivers and the i686 build.
- ELM327, BLE and Android transports (Phases 9, 10, 11).
- Live data logging, CSV, DTC reading beyond what the CLI already does, vehicle catalogs, and any vehicle coverage claim. The GUI reports what an ECU answered and infers no identity from labels or filenames.
- macOS and installers or signing (Deferred: Release and distribution).

## 5. Safety and confirmation design

- **No write path exists in this slice.** The GUI backend registers exactly four Tauri commands, one per row above. There is no generic "send bytes" command, no raw-request command and no WriteAction type in the GUI crate. The Tauri capability file grants the webview only those four. A host test lists the registered commands and fails on any other name.
- **The webview is untrusted for authorization.** A boolean "confirmed" sent from JavaScript is never accepted as consent.
- **Read-only confirmation matches the CLI.** `scan` and `read-did` show bus, ECU IDs and action, then require a click, as the CLI prompts. The flow is two calls: `plan_*` returns a plan and a backend-held request id; `run_*` takes only that id and refuses an unknown or expired one. There is no `--yes` equivalent in the GUI. (Default, user can change: keep the prompt for read-only actions, as the CLI does, although OD-14 does not require it for reads.)
- **Future writes must pass `authorize_write`.** When a write screen is eventually planned, it implements the core's `Interaction` port in the backend (the modal), builds a `WriteRequest` (explicit vehicle, ECU identity result, capabilities, `allow_unknown_identity` off by default), and calls `authorize_write`. It receives an `Authorized<T>` bound to one session (AD-5) and never constructs one. Mismatch always refuses. Unknown identity needs its own deliberate opt-in, separate from the confirmation. A test per write operation asserts it cannot run without preflight, as the spine requires. A write screen is its own plan, with its own approval under OD-14, and is not part of Phase 12's first slice.
- **Session ownership (AD-4).** One backend session owns the transport. The UI receives a handle id, never the transport. Closing the window or the session drops the transport. Commands that need a session while another is open fail with a typed error rather than queueing.
- **Errors.** The GUI branches on `CoreError` variants, never on message text, and shows the ECU address, service ID and raw reply bytes the variant carries.
- **Threading.** Driver calls run on a dedicated blocking worker, never the UI thread, with cancellation through the core's `Cancel` port. Requests are never retried automatically after an ECU accepted them (spine, State and cross-cutting).
- **Evidence labels.** Every status or test report for this phase must say which of simulated, captured-message, emulator, or real hardware it used. Host tests do not establish electrical timing or driver compatibility.

## 6. Phase steps

Each step is small and ends with a Docker host gate (AD-10). Hardware is never part of a step unless a separate approval says so.

1. **Spike (gate for the framework).** In Docker, build a hello-world Tauri 2 app for `x86_64-pc-windows-gnu` and `x86_64-unknown-linux-gnu`, with no project code. Success means both compile and link, the dependency licences are listed and GPL-3.0-only compatible, and `check-core-deps.sh` still passes with the new crate added. A window cannot be opened in the container, so "it runs" is **not** claimed from this step. Fail means choose egui and rewrite steps 2 to 6 for it.
2. **Crate and dependency rule.** Add `crates/gui` as a leaf crate depending on core, link, services and transports. Extend `check-core-deps.sh` to assert no core crate gains a UI or webview crate. No change to any core contract. Adding a workspace member is a decision (OD-G3).
3. **Backend commands.** Implement the four commands by calling the CLI's existing logic. Move shared logic out of `crates/cli` only if duplication would otherwise result, and only with the CLI tests still passing. Host tests use the scripted raw-CAN bus and the firmware-peer loopback that the CLI tests already use.
4. **Frontend.** Four screens, the plan-then-run confirmation modal, typed error display, a visible "read-only" banner, and the local-x64-driver note. Vanilla frontend with no bundler (no npm, so AD-12 is not extended).
5. **Allowlist and safety tests.** Command-list test, capability-file test, plan-id tests (unknown, expired, replayed), session-ownership tests, and a test that a declined plan sends and connects nothing (mirroring `commands.rs`).
6. **Packaging in Docker.** Produce the Windows x64 and Linux x86_64 binaries into `build/docker`. No signing, no installer. Record that they were not run on a desktop, unless the user separately runs them.
7. **User-run check (optional, separate approval).** A person with the adapter runs the GUI on a real machine. This is hardware evidence and needs the OD-14 authorization. Out of scope for this plan's tests.

## 7. Test strategy (host tests, no hardware)

- **Backend logic:** unit tests of the four commands over fake transports and the scripted bus (simulated). Same coverage the CLI has: declined or unplanned run sends nothing, capability refusal comes before the question, `adapters` off Windows returns an explicit "cannot enumerate" error with no list.
- **Safety:** allowlist test (exactly four commands), no `WriteAction` or `authorize_write` caller exists in `crates/gui` (a grep-style test, so the first write change must update it knowingly), plan-id replay and expiry tests.
- **Dependency gates:** `check-core-deps.sh` (AD-1), `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --locked`, plus a licence listing of the new dependency tree.
- **Frontend:** state-machine tests of the plan, confirm, run flow in the backend. A browser-driven UI test is **not** part of the first slice, because Docker has no display. (Default, user can change: add a headless webview test later if the spike shows it is practical.)
- **Not covered, and not claimed:** window behaviour on a real desktop, WebView2 install behaviour, driver loading on a real machine, adapter timing, vehicle compatibility. The x64 driver has only been compiled, never run.

## 8. Decisions the user must make

OD-4 option lists, recommendation first. The driver question is already settled and is not reopened.

**OD-4 framework (blocks Phase 12 step 2):**

1. **Tauri 2, vanilla frontend, gated by the step 1 spike (recommended).** If the spike fails, go to option 2.
2. egui / eframe, pure Rust. Choose this now if you prefer one language and no webview, and accept weaker accessibility and a plainer confirmation dialog.
3. Qt via a Rust binding. Choose only if you already want Qt for another reason.
4. Local web UI served on localhost. Not recommended (section 3).
5. Compose Multiplatform. Not recommended (section 3).

**Further decisions:**

- **OD-G1 Spike gate.** Default: run the step 1 spike before committing to Tauri. Alternative: pick egui now and skip it.
- **OD-G2 Frontend tooling.** Default: vanilla JS, no npm, no AD-12 change. Alternative: allow npm and write an AD-12 amendment first.
- **OD-G3 New workspace member `crates/gui`.** Default: yes, as a leaf crate, like `crates/android` in OD-A5.
- **OD-G4 Read-only confirmation.** Default: keep the plan-and-click prompt for scan and read-did, as in the CLI. Alternative: drop it for reads, as OD-14 allows.
- **OD-G5 Windows toolchain.** Default: `x86_64-pc-windows-gnu` in the existing Docker image. Alternative if the spike shows Tauri needs MSVC: `cargo-xwin`, which adds a toolchain.
- **OD-G6 Order against other phases.** Default: do Phase 12 after the CLI has run once on a real driver, as the spine's "revisit after the CLI works end to end" says. Today no CLI command has run on real hardware.

Defaults I chose without asking the user (the party-mode skill had questions, and the caller was not available): the initiative was treated as loose, no memory file was written, and the panel ran inline in session mode with four personas. All can be changed.

## 9. Party-mode panel (condensed)

Session mode, one mind voicing four personas. Opinions only. The record is trimmed to the positions that shaped this plan.

**Winston (architect):** The adapter rule is the whole story. The GUI is a leaf. Whatever we pick must not need anything inside core, and OD-4 already killed the i686 problem. I want the thing that gives me the narrowest door between the UI and the bus. That is Tauri's command list.

**Amelia (developer):** Narrow door, yes, but I have to build it in a Debian container. Tauri on `x86_64-pc-windows-gnu` is a claim I cannot back. egui compiles with plain cargo today. I will not promise Tauri until a spike builds.

**Sally (UX):** I will fight egui here. The confirmation is the safety feature. It has to show a vehicle label, an ECU list and a bus clearly, be keyboard-reachable and work with a screen reader. Canvas widgets are poor at that. A webview modal gives me real focus order and labels.

**John (PM):** Then make it a gate, not an argument. Spike first, small, pass or fail, and egui is the named fallback. And the first slice is the CLI's four commands, nothing new. No write screen. The moment someone adds a "clear codes" button, it is a new plan.

**Winston:** Agreed, and the webview must not be trusted. A "confirmed: true" from JavaScript is not consent. The backend holds the pending plan and the click just names an id.

**Amelia:** Local web UI is dead on arrival. A localhost port that talks to a car is a CSRF target.

**Sally:** And no npm. Vanilla frontend, four screens. A bundler is a supply-chain surface AD-12 does not cover.

**Where they did not agree:** Amelia would still pick egui today for build risk, and Sally and Winston would pick Tauri for the confirmation UI and the narrow command door. The recommendation above follows the majority and keeps Amelia's objection as the spike gate.
