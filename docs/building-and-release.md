# Building and releasing

Everything builds in Docker (decision AD-10). On Windows, run it from the WSL Debian distro, not from Windows
itself. The images pin the Rust toolchain by digest.

## Build each part

Create the output directory once: `mkdir -p build/docker`. The services are in `compose.yaml`; each runs the same
script a local `docker run` would.

| Command | What it does | Output in `build/docker/` |
|---|---|---|
| `docker compose run --rm --build test` | `cargo fmt --check`, clippy with `-D warnings`, `cargo test --workspace` | none |
| `docker compose run --rm --build core-deps` | checks that the core crates depend on nothing platform-specific (AD-1) | none |
| `docker compose run --rm --build cli-linux` | the `opencardev` command line, Linux x86_64, packaged | `opencardev-cli-<v>-linux-x86_64.tar.gz` |
| `docker compose run --rm --build cli-windows-i686` | the command line for 32-bit Windows (J2534 drivers are 32-bit, AD-11), packaged | `opencardev-cli-<v>-windows-x86.zip` |
| `docker compose run --rm --build desktop-linux` | the desktop window, Linux x86_64: the shell's fmt, clippy and tests, then build and package | `opencardev-desktop-<v>-linux-x86_64.tar.gz` |
| `docker compose run --rm --build desktop-windows` | the desktop window, Windows x64 (gnu), packaged with `WebView2Loader.dll` | `opencardev-desktop-<v>-windows-x64.zip` |
| `bash tools/docker/build-android.sh` | the Android app: the Rust gate, the native library for arm64-v8a, armeabi-v7a, x86 and x86_64, the UniFFI Kotlin bindings, Gradle unit tests and the debug APK | `android/app/build/outputs/apk/debug/app-debug.apk` |

The Android script needs two images first: `docker build -t opencardev-android -f docker/android.Dockerfile docker`
and `docker build -t opencardev-test -f docker/rust.Dockerfile .`. Pass `--skip-rust`, `--skip-bindings` or
`--skip-gradle` to leave a stage out.

`docker compose` is not installed in the WSL Debian distro this project was developed in, so the services were run
as the equivalent `docker run` commands there (the same scripts, with the project mounted). The compose file itself
is first exercised by the GitHub Actions workflow below.

Each archive holds the binary (and `WebView2Loader.dll` for the Windows desktop), `LICENSE`, a README,
`THIRD-PARTY-NOTICES.txt` and `SHA256SUMS`. They are reproducible given `SOURCE_DATE_EPOCH` (the workflow sets it to
the commit time), unsigned, and have no installer. `tools/docker/package.sh <desktop|cli> <target>` builds the
archive; `desktop/Cargo.lock` changes only with `OPENCARDEV_UNLOCKED=1`.

## GitHub Actions

`.github/workflows/build.yml` runs on pushes to `main` and `dev`, on pull requests to them, on tags `v*.*.*` and by
hand. It is modelled on `opendiag-firmware`'s workflow.

1. `check`: the `test` and `core-deps` services. On a tag it first checks that the tag matches `Cargo.toml`,
   `desktop/Cargo.toml` and the Android `versionName`.
2. `package`: the four CLI and desktop services above, one job each. Each archive is unpacked and checked against
   its own `SHA256SUMS` before it is uploaded.
3. `android`: the Android script without its Rust stage (`check` already runs those tests), then the APK is named
   `opencardev-android-<v>-debug.apk`.
4. `release`, on a tag only: downloads everything, checks it again, writes one `SHA256SUMS` and runs
   `gh release create` with generated notes and a caveats file. A tag with a `-` in it is a pre-release.

To release: make the three versions agree, tag `vX.Y.Z` (or `vX.Y.Z-rc1`) and push the tag.

**Limits.** The workflow has never run on GitHub (there is no remote yet). The APK is signed with the debug key; there
is no release keystore, so it is not a store build. Not built: the CLI for Windows x64 or Linux arm64, the desktop for
macOS or arm64, the loopback gate (it needs the firmware repository's driver) and the phone `androidTest`s. There are
no caches, so runs are slow, and the build is not checked for byte-for-byte reproducibility. The desktop image's apt
packages are not version-pinned. `WebView2Loader.dll` is Microsoft's, under Microsoft's terms, which have not been
checked. Nothing here has run on a vehicle.
