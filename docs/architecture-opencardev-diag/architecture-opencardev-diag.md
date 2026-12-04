---
name: 'OpenCarDev-Diag'
type: architecture-spine
purpose: build-substrate
altitude: initiative
paradigm: 'hexagonal (ports and adapters)'
scope: 'The OpenCarDev-Diag repository: a Rust diagnostic core exported through UniFFI, with CLI and Android frontends, native transports, and Docker-only builds'
status: draft
created: '2026-11-17'
updated: '2026-11-21'
binds: []
sources:
  - docs/architecture-opencardev-diag/.memlog.md
  - docs/plan-opencardev-diag.md
  - docs/j2534-review-notes.md
  - ../opendiag-firmware/compose.yaml
  - ../opendiag-firmware/Dockerfile
  - ../SAE-J-2534-1-0500-2022-en.pdf
---

# Architecture Spine — OpenCarDev-Diag

## Design Paradigm

Hexagonal (ports and adapters). The core is the hexagon: protocol, session, and authorization logic with no platform code. Ports are the traits and foreign callback interfaces the core defines. Adapters sit outside: the CLI, the desktop GUI (later), the Android app, and the per-platform transports. Adapters depend on the core. The core never depends on an adapter.

## Invariants & Rules

### AD-1 — The core has no platform dependency

- **Binds:** every crate under the core (`opencardev-core`, `opencardev-link`, `opencardev-services`).
- **Prevents:** a serial, BLE, USB, or Android API reaching protocol code, so each platform forks the protocol logic.
- **Rule:** The dependency graph of a core crate must not contain serial, BLE, USB, `libloading`, `winreg`, Android, or UI crates. Platform crates appear only in transport crates and frontends. `tools/docker/check-core-deps.sh` checks this in the container by listing the core's dependency tree. It is not yet wired into CI.

### AD-2 — The Transport port is the only path to hardware

- **Binds:** protocol, service, and session code; all frontends.
- **Prevents:** adapter framing or driver calls inside diagnostic logic. The J2534 backend and the ELM327 backend would otherwise each leak into the services.
- **Rule:** Code above the link layer imports the `Transport` trait only. Only transport crates and the Kotlin transport implementations may call a driver, a serial port, or an OS radio API.

### AD-3 — Native transports cross the FFI in whole frames, and Rust owns link state

- **Binds:** the Android transports (BLE, USB CDC or host, classic Bluetooth SPP) and the `opencardev-ffi` crate.
- **Prevents:** a per-byte FFI loop with timing spread across two languages, and two owners of one link state machine.
- **Rule:** Kotlin performs connect, disconnect, write, and notification delivery only. It pushes received bytes into a bounded queue. Rust pulls with a timeout. Timing, retries, and ISO-TP reassembly live in Rust only. A call crosses the FFI at most once per frame or write.

### AD-4 — One open session owns one transport

- **Binds:** `opencardev-core` session types; every frontend.
- **Prevents:** two sessions sharing one adapter, and a frontend holding a transport after its session closed.
- **Rule:** Opening a session takes exclusive ownership of its transport. Frontends receive a session handle, never the transport. The session alone asks the transport to connect; Kotlin opens no radio or USB link outside a session call. Closing the session, or dropping it, releases the transport and any programming voltage or pin drivers it holds.

### AD-5 — Write operations need an Authorized value created by preflight

- **Binds:** flash, erase, reset, fault clearing, programming voltage, and pin-driver control. Every frontend.
- **Prevents:** a frontend calling a write operation directly, or a confirmation being skipped on one platform.
- **Rule:** Each write operation takes an `Authorized<T>` argument. Only the core's `preflight` module constructs it. Preflight runs identity, compatibility, and trust checks before it asks the `Interaction` port for confirmation. `--yes` answers the confirmation and nothing else. An `Authorized<T>` is bound to one session and the ECU identity preflight checked, and it is invalid once that session closes. A cached identity or an earlier token never authorizes a new write. A test per write operation asserts that it cannot be called without preflight.

### AD-6 — Services see complete messages; the link layer owns framing

- **Binds:** `opencardev-link` and `opencardev-services`.
- **Prevents:** UDS or KWP code that depends on how a particular adapter frames its traffic.
- **Rule:** Link provides ISO-TP (15765-2), ISO 9141-2, and ISO 14230 framing. Services (UDS 14229, KWP2000 14230, OBD J1979) take complete messages on a bus, and they never import a transport. A transport never delivers a partial message as a frame: start-of-message and break indications are dropped, and error indications are kept (`crates/transports/src/j2534/transport.rs`).

### AD-7 — Capabilities are declared data, and unknown means unsupported

- **Binds:** every transport and every operation that opens a bus.
- **Prevents:** a clone adapter that silently fails a UDS request, or an operation that starts on a bus the adapter cannot drive.
- **Rule:** Each transport declares its capability set: buses (CAN 11-bit and 29-bit, K-Line, J1850), initialisation (KWP fast and five-baud), voltage and pin controls, and framing mode (AD-8). An operation refuses to start when the capability is missing. An unidentified adapter gets the most restrictive profile.

### AD-8 — A transport declares its framing mode

- **Binds:** transport implementations and link.
- **Prevents:** services that behave differently on J2534 and ELM327.
- **Rule:** A transport is either `RawFrames` (the core runs ISO-TP) or `AdapterFramed` (the adapter returns complete messages for OBD requests, as ELM327 does). Both modes return the same complete-message type to services. A transport that is `AdapterFramed` for one bus declares it per bus in its capability set (AD-7).

### AD-9 — The FFI exports UniFFI types, with one stable error enum

- **Binds:** `opencardev-ffi` and the Kotlin app.
- **Prevents:** Kotlin code that parses error text, and error variants that change names between releases.
- **Rule:** The FFI exposes only UniFFI-annotated types. Errors are one `CoreError` enum with stable variant names. Kotlin branches on variants and never inspects a message string.

### AD-10 — Every build and test runs in Docker from WSL

- **Binds:** every build, test, and packaging step in this repository.
- **Prevents:** a host toolchain that differs between developers, and builds that cannot be reproduced.
- **Rule:** Run builds as `docker compose run --rm --build <service>` from a WSL shell. Base images are pinned by digest. Output is written to `build/docker`, which is ignored by git. The Dockerfile uses `linux/amd64`. No build path depends on a Windows or macOS toolchain.

### AD-11 — Windows artifacts that load J2534 drivers are 32-bit

- **Binds:** any Windows executable or library that loads a J2534 driver.
- **Prevents:** a 64-bit process that cannot load the 32-bit driver DLLs that 32-bit installers register in the `WOW6432Node` registry view, which a 64-bit process does not read.
- **Rule:** Build artifacts that load third-party J2534 drivers for `i686-pc-windows-gnu`. An artifact that loads only the OpenDIAG driver may be built for `x86_64-pc-windows-gnu`, and must not load any other J2534 driver. The CLI took a `--driver` path for any driver, so it stayed `i686`. Other artifacts may use `x86_64`. (Amended 2026-11-21, OD-4: the GUI is x64 and loads only the OpenDIAG driver. Amended 2026-12-03: the CLI is built for both `i686` and `x86_64`. The `i686` build is the one for third-party 32-bit drivers. The `x86_64` build is for the OpenDIAG x64 driver. Both still take `--driver`, and the OpenDIAG identity gate refuses any driver that is not the OpenDIAG driver, with its reason, before any bus connect or pin read. The `x86_64` CLI cannot load a 32-bit DLL, and its `adapters` lists both registry views.) The `opencardev-core` crate builds for both. [ADOPTED] from the existing J2534 driver model. The rule is Windows-specific. On Linux the driver is a shared object, `libopendiag.so`, built for x86_64, armhf, and arm64 in the firmware repository, and the same transport loads it.
- **Evidence (2026-11-21):** The rule does not say J2534 drivers must be 32-bit. A driver built for x64 can register in the native `HKLM\SOFTWARE\PassThruSupport.04.04` view and load from `System32`. The Tactrix Openport driver source (james-portman/j2534, `extras/j2534_x64.reg` and `extras/j2534_x86.reg`, 2024-09-15) does this. Its README says the SAE J2534-1 specification gives no guidance for x64. The consequence is what the rule guards against: an x64 GUI cannot see existing third-party 32-bit drivers. This is source evidence only, not a run. The scratch x64 build of the OpenDIAG driver (OD-4) is not yet registered or loaded.

### AD-12 — Dependencies come from public registries only

- **Binds:** `Cargo.toml`, `Cargo.lock`, and the Gradle build files of this repository.
- **Prevents:** a dependency on another project's source tree. That couples two separately released codebases, and a path dependency outside this repository cannot be seen from the Docker build context.
- **Rule:** Cargo dependencies come from crates.io, pinned by `Cargo.lock`. No path or git dependency points at code outside this repository. Gradle dependencies come from Maven Central or Google Maven, with explicit versions. The J2534 driver is a runtime dependency, not a build dependency. The user supplies its path, and this repository neither builds nor vendors it.

### AD-13 — J2534 channel data is the data field, verbatim

- **Binds:** the J2534 transport and the link layer.
- **Prevents:** a transport re-framing messages, and link code that reads adapter identifiers without knowing they are present.
- **Rule:** `Frame.bytes` and `send` bytes are the J2534 data field unchanged. On a CAN channel the data starts with the 4-byte CAN ID. On an ISO 15765 logical channel it starts with the 4-byte ID, or 5 bytes when extended addressing is set (`main/j2534.c:330` in the firmware). The link layer builds that prefix on send and strips it on receive. The transport does not interpret it.

### AD-14 — A J2534 capability profile lists what the adapter accepts

- **Binds:** `opencardev_capabilities()` in the J2534 transport, and any transport that declares an adapter firmware's profile.
- **Prevents:** a profile that promises SAE behaviour the adapter does not implement, and a profile that hides behaviour the adapter has beyond SAE.
- **Rule:** The profile lists what the adapter's firmware accepts (AD-7), not what the SAE text allows. Each place where the adapter is wider or narrower than SAE is recorded in `docs/j2534-review-notes.md` until the firmware owner confirms it.

## Consistency Conventions

| Concern | Convention |
| --- | --- |
| Naming (crates, files, interfaces, events) | Crates prefixed `opencardev-`. Rust modules `snake_case`, types `UpperCamelCase`. Kotlin mirrors the UniFFI names. Protocol names match their standard (`isotp`, `uds`, `kwp2000`, `obd_j1979`). |
| Data & formats | Byte payloads are `Vec<u8>` on the Rust side and `ByteArray` in Kotlin. Identifiers (CAN IDs, DIDs, PIDs) are typed newtypes, not bare integers. Timestamps are monotonic milliseconds from the session start. |
| Errors | One `CoreError` enum (AD-9). Each variant carries the ECU address, the service ID, and the raw reply bytes where they exist. Protocol replies are checked strictly, and every check fails with a typed error. Transport failures from Kotlin (disconnect, permission denied, radio off) map to a `CoreError::Transport` variant that carries a platform-neutral reason code. |
| Timing | Frame timestamps are monotonic milliseconds from the transport's clock. A transport uses the adapter's clock when the adapter reports one. It extends the 32-bit counter to 64 bits, choosing each wrap by the host's elapsed time between deliveries, so that a small backward step is not counted as a wrap and a gap over 35 minutes is still correct (J2534 does this, while frames are returned within 35 minutes of arrival). Otherwise it uses the time of receipt. The session never compares them with wall-clock time. Timeouts are measured in Rust only (AD-3). |
| State & cross-cutting | No printing from the core. Progress and cancellation go through `Events` and `Cancel` ports. Configuration is read by the frontend and passed in. Requests are never resent automatically once the ECU has accepted them. |
| Commits | Conventional Commits with the area as scope, e.g. `feat(transport-elm): add BLE framing`. |

## Stack

| Name | Version |
| --- | --- |
| Rust toolchain | 1.97.1 |
| UniFFI (uniffi, uniffi-bindgen) | 0.32.2 (locked; requirement 0.32.0) |
| cargo-ndk | 4.1.2 |
| Android minimum API (minSdk) | 26 |
| Android compile API (compileSdk) | 37.1 |
| Android SDK Build-Tools | 37.0.0 |
| Android NDK | r30 (30.0.16248370) |
| Kotlin | 2.4.21 |
| Gradle | 9.9.2 |
| Android Gradle Plugin | 9.5.1 |
| Jetpack Compose (BOM) | 2026.11.01 (Compose 1.13.0) |
| SAE J2534-1 pass-thru API (J2534 backend spec) | v05.00 (2022 edition in the workspace) |
| Docker base image (Rust builds) | rust:1.97.1-bookworm, pinned by digest (sha256:0e2bcaef…) |
| MinGW i686 toolchain (Windows J2534 builds) | gcc-mingw-w64-i686 12.2.0-14+25.2, binutils-mingw-w64-i686 2.40-2+10.4 |
| libloading (loads the J2534 library; `transports` crate only) | 0.8.9 (locked; requirement 0.8) |

Verified against the web on 2026-11-17: UniFFI 0.32.0 (secondhand), cargo-ndk 4.1.2 (docs.rs). Android toolchain pinned on 2026-11-21 (OD-7, OD-8), one version per package, latest stable: AGP 9.5.1 (developer.android.com/build/releases/gradle-plugin, AGP 9.5.0 dated October 2026; 9.6 is still alpha), Gradle 9.9.2 (gradle.org/releases, released 2026-11-19; AGP 9.5 needs at least 9.6.0), Kotlin 2.4.21 (kotlinlang.org/docs/releases.html, 2026-10-08), NDK r30 LTS (developer.android.com/ndk/downloads), Compose BOM 2026.11.01 with Compose 1.13.0 (developer.android.com/blog/posts/jetpack-compose-november-2026-release, 2026-11-18). The earlier Compose 1.12.1 pin is superseded. Compose 1.13 needs Kotlin 2.2 or newer and compileSdk 37.1, which replaces the earlier compileSdk 37. Not confirmed on an official page: the `platforms;android-37.1` and `build-tools;37.0.0` package IDs (only secondary sources, and AGP 9.5 documents a maximum of API 37 and default build-tools 36.0.0). Run `sdkmanager --list` when the Docker image is built. cargo-ndk and UniFFI were not re-checked on 2026-11-21 and are unchanged. The Rust base-image digest is pinned and was pulled on 2026-11-17.

## Structural Seed

### Context and containers

```mermaid
flowchart LR
  subgraph Frontends
    CLI[opencardev CLI]
    GUI[Desktop GUI - later]
    APP[Android app - Kotlin/Compose]
  end
  subgraph Core[Rust core]
    FFI[opencardev-ffi]
    SVC[opencardev-core + services + link]
    TR[Transport adapters]
  end
  CLI --> SVC
  GUI --> SVC
  APP --> FFI
  FFI --> SVC
  TR --> SVC
  CLI --> TR
  TR --> HW[Adapters: J2534 drivers, ELM327, OpenDIAG firmware]
  APP -. callbacks .-> TR
```

### Dependency direction

```mermaid
flowchart TB
  FE[Frontends: CLI, GUI, Android] --> FFI[opencardev-ffi]
  FE --> TRN[Desktop transports]
  FFI --> CORE[opencardev-core]
  TRN --> CORE
  SVC[services: UDS, KWP2000, OBD] --> LINK[link: ISO-TP, ISO 9141, ISO 14230]
  LINK --> CORE
  TRN -. implements port .-> CORE
```

### Deployment and environments

- **Developer machine:** Windows host, WSL shell, Docker. All builds and tests run in containers (AD-10).
- **Build outputs:** `build/docker/` on the host. Desktop binaries, the Android AAR and APK, and test reports.
- **Test environments:** host-side unit tests with captured-message fixtures in the container. No vehicle or adapter is required. Hardware checks are separate, and only run when the task authorizes them (workspace safety rule).
- **Android device:** the target for BLE, USB host, and classic Bluetooth. Not part of the container build.

### Source tree

```text
OpenCarDev-Diag/
  Cargo.toml              # workspace; crates.io dependencies only (AD-12)
  compose.yaml            # one service per build (AD-10)
  docker/                 # Dockerfiles, pinned by digest
  crates/
    core/                 # opencardev-core: session, preflight, Authorized<T>, ports (AD-1, AD-4, AD-5)
    link/                 # ISO-TP, ISO 9141, ISO 14230 framing (AD-6)
    services/             # UDS, KWP2000, OBD J1979 (AD-6)
    transports/           # J2534 (implemented in src/j2534 from the SAE spec), ELM327 and OpenDIAG firmware (planned) (AD-2, AD-7, AD-8, AD-13, AD-14)
    ffi/                  # UniFFI exports only (AD-9)
    cli/                  # opencardev binary
  android/                # Gradle project: Kotlin transports and Compose UI (AD-3)
  docs/                   # architecture spine, memlog, plan, and J2534 review notes
```

## Deferred

- **Desktop GUI framework.** Tauri or Compose Multiplatform, or a later choice. It sits in an adapter and does not change any core contract. Revisit after the CLI works end to end.
- **Vehicle catalog format and storage.** A format defined in this repository. Revisit before the first vehicle-specific feature.
- **Programming strategies** (flash containers, per-manufacturer write procedures). Designed here when the first write path is planned. Each one passes through AD-5.
- **DoIP (ISO 13400) transport.** A later transport. The capability model (AD-7) already accommodates it, so no contract change is needed now.
- **Release and distribution.** Signing (Android APK or AAB, Windows, macOS), GitHub Releases, and CI workflows. Docker parity (AD-10) holds for any CI added later. Revisit at the first release.
- **Observability.** No telemetry and no remote logging in the first build.
- **iOS.** Out of scope for this repository.
- **J2534 pin control and programming voltage.** Not in the J2534 transport yet. Both change the adapter's output pins, so they wait for AD-5 preflight and `Authorized<T>`.
- **J2534 periodic messages, extra filters, ISO 15765 padding, and J2610.** Not implemented. The firmware's support is recorded in `docs/j2534-review-notes.md`.

## Open Decisions

Each item needs a decision from the user. The stated default is what the plan assumes until then.

- **OD-1 Licence.** Settled 2026-11-21: GPL-3.0-only, the same as `opendiag-cli`. The repo root holds `LICENSE`, and the workspace manifest declares `license = "GPL-3.0-only"`.
- **OD-2 Android minSdk.** Default 26 (BLE and USB host available, Android 8). The AndroidX default is 24. Needs the user's target device list.
- **OD-3 Windows i686 in Docker.** Resolved in scaffold, 2026-11-17: `i686-pc-windows-gnu` builds in the pinned Rust image with the MinGW i686 packages. The exported `opencardev.exe` is a PE32 i386 binary and runs `--version`. Not yet exercised against a real 32-bit J2534 driver. The `opencardev-transports` crate, including the J2534 module, also builds and passes clippy for this target (2026-11-17).
- **OD-4 Desktop GUI and J2534.** If the GUI loads J2534 drivers, it is an i686 build (AD-11). Tauri's WebView2 support on i686 is unverified.
- **OD-5 J2534 API scope.** Default: SAE J2534-1 v05.00 only. Support for older v04.04 drivers is not planned.
- **OD-6 ELM327 capability matrix.** Measured per adapter on hardware, not inferred from clone labels. The first ELM327 profile is blocked on a list of adapters the user owns.
- **OD-7 Android SDK and NDK versions** for the Docker image. Settled 2026-11-21: latest stable, one version each. compileSdk 37.1, Build-Tools 37.0.0, NDK r30 (30.0.16248370). Sources in the Stack section. The 37.1 platform and Build-Tools 37.0.0 package IDs still need a check with `sdkmanager --list`.
- **OD-8 Kotlin and Gradle versions.** Settled 2026-11-21: latest stable. Kotlin 2.4.21, Gradle 9.9.2, AGP 9.5.1 (needs Gradle 9.6.0 or newer and JDK 17), Compose BOM 2026.11.01. Sources in the Stack section. Open check: AGP 9.5 documents API 37 as its maximum, while Compose 1.13 requires compileSdk 37.1. Confirm the first Android build accepts it.
- **OD-9 Firmware CAN and K-Line rates.** The firmware accepts CAN at 50 kbit/s and 1 Mbit/s, which SAE does not list, and K-Line from 1200 to 15625 bit/s. Default: declared as accepted (AD-14). The firmware owner confirms (review notes 1 and 2).

OD-10 to OD-14 (five-baud init range, Linux driver source, firmware route, frame padding flag, and hardware authorization) are in `docs/plan-opencardev-diag.md`, with the phase each one blocks.
