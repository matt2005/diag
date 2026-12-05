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
| `docker compose run --rm --build cli-windows-i686` | the command line for 32-bit Windows, for 32-bit J2534 drivers (AD-11), packaged | `opencardev-cli-<v>-windows-x86.zip` |
| `docker compose run --rm --build cli-windows-x64` | the command line for 64-bit Windows, for the OpenDIAG x64 driver (AD-11), packaged | `opencardev-cli-<v>-windows-x64.zip` |
| `docker compose run --rm --build desktop-linux` | the desktop window, Linux x86_64: the shell's fmt, clippy and tests, then build and package | `opencardev-desktop-<v>-linux-x86_64.tar.gz` |
| `docker compose run --rm --build desktop-windows` | the desktop window, Windows x64 (gnu), packaged with `WebView2Loader.dll` | `opencardev-desktop-<v>-windows-x64.zip` |
| `bash tools/docker/build-android.sh` | the Android app: the Rust gate, the native library for arm64-v8a, armeabi-v7a, x86 and x86_64, the UniFFI Kotlin bindings, Gradle unit tests and the debug APK | `android/app/build/outputs/apk/debug/app-debug.apk` |

The Android script needs two images first: `docker build -t opencardev-android -f docker/android.Dockerfile docker`
and `docker build -t opencardev-test -f docker/rust.Dockerfile .`. Pass `--skip-rust`, `--skip-bindings` or
`--skip-gradle` to leave a stage out.

The scripts in `tools/docker` and `android/gradlew` are committed without the executable bit (the repository is
committed from Windows), so every call goes through the interpreter: `bash tools/docker/<script>` and
`sh ./gradlew`. Running one directly fails on a Linux checkout with "Permission denied" (the first two CI runs failed
this way).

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
2. `cli` and `desktop`: one job per target in a matrix each (CLI: Linux x86_64, Windows 32-bit and Windows x64; desktop: Linux
   x86_64 and Windows x64), running the services above. The shared action `.github/actions/archive` unpacks each
   archive and checks it against its own `SHA256SUMS` before uploading it.
3. `mobile`: a matrix for the mobile apps, with one entry today, Android. It runs the Android script without its Rust
   stage (`check` already runs those tests), then names the APK `opencardev-android-<v>-debug.apk`.
4. `release`, on a tag only: downloads everything, checks it again, writes one `SHA256SUMS` and runs
   `gh release create` with generated notes and a caveats file. A tag with a `-` in it is a pre-release.

To release: make the three versions agree, tag `vX.Y.Z` (or `vX.Y.Z-rc1`) and push the tag.

## Signing the Android APK

Android refuses to install an APK over one signed with a different key, so every build must use the same key or the
app has to be uninstalled first. The build reads the key from the environment (`android/app/build.gradle.kts`); with
nothing set it falls back to the machine's own debug key, which differs on every fresh machine and CI run.

Make the key once, outside the repository (`*.jks` and `*.keystore` are gitignored):

```sh
keytool -genkeypair -v -keystore opencardev.jks -alias opencardev -keyalg RSA -keysize 4096 -validity 10000
```

Locally, from WSL: `OPENCARDEV_KEYSTORE=/path/opencardev.jks OPENCARDEV_KEYSTORE_PASSWORD=... OPENCARDEV_KEY_ALIAS=opencardev bash tools/docker/build-android.sh`
(`OPENCARDEV_KEY_PASSWORD` defaults to the store password). The file is mounted read-only into the container; the
passwords are passed by name, not on the command line.

On GitHub, set the repository secrets `ANDROID_KEYSTORE_BASE64` (`base64 -w0 opencardev.jks`),
`ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` and, if it differs, `ANDROID_KEY_PASSWORD`. A tag build fails
without the keystore secret; other runs without it (forks, pull requests) get a throwaway debug key. Keep a backup of
the key: losing it means every installed copy must be uninstalled once. The APK is still a debug build, not a store
build.

**Limits.** The workflow has run on GitHub several times (2026-12-03 to 2026-12-05). The first runs failed because the build scripts are committed without the executable bit; once they were called through `bash` and `sh`, all jobs passed, and the first tag run (`v0.1.0`) passed too, including the release job, which published the five packages, the debug APK and `SHA256SUMS`. The APK is a debug build; until the signing secrets above are set it is signed with a throwaway key. Not built: the CLI for Linux arm64, the desktop for
macOS or arm64, the loopback gate (it needs the firmware repository's driver) and the phone `androidTest`s. There are
no caches, so runs are slow, and the build is not checked for byte-for-byte reproducibility. The desktop image's apt
packages are not version-pinned. `WebView2Loader.dll` is Microsoft's, under Microsoft's terms, which have not been
checked. Nothing here has run on a vehicle.
