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
| `bash tools/docker/build-android.sh` | the Android app: the Rust gate, the native library for arm64-v8a, armeabi-v7a, x86 and x86_64, the UniFFI Kotlin bindings, Gradle unit tests, the debug APK and the release APK | `android/app/build/outputs/apk/debug/app-debug.apk` and `android/app/build/outputs/apk/release/app-release.apk` |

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
the commit time, apart from a signature's timestamp) and have no installer; the Windows programs are signed when a certificate is supplied (see Signing the Windows programs below). `tools/docker/package.sh <desktop|cli> <target>` builds the
archive; `desktop/Cargo.lock` changes only with `OPENCARDEV_UNLOCKED=1`.

## GitHub Actions

`.github/workflows/build.yml` runs on pushes to `main` and `dev`, on pull requests to them, on tags `v*.*.*` and by
hand. It is modelled on `opendiag-firmware`'s workflow.

0. `version`: GitVersion 6 (the `gittools/actions` setup and execute steps, as in `crankshaft-core`'s CI) computes the
   version from the git history and tags. On a tag it fails unless the tag is exactly that version. It also gives the
   commit count, used as the Android `versionCode`.
1. `check`: the `test` and `core-deps` services.
2. `cli` and `desktop`: one job per target in a matrix each (CLI: Linux x86_64, Windows 32-bit and Windows x64; desktop: Linux
   x86_64 and Windows x64), running the services above. The shared action `.github/actions/archive` unpacks each
   archive and checks it against its own `SHA256SUMS` before uploading it.
3. `mobile`: a matrix for the mobile apps, with one entry today, Android. It runs the Android script without its Rust
   stage (`check` already runs those tests), then names the APKs `opencardev-android-<v>-debug.apk` and `opencardev-android-<v>-release.apk`. `<v>` in every
   archive name is the `version` job's version.
4. `release`, after everything above passes, on a push to `main` (a release), a push to `dev` (a pre-release) or a
   `v*.*.*` tag pushed by hand, or a manual run of one of those branches with the `release` input ticked: downloads everything, checks it again, tags the commit `v<version>` (CI pushes the tag
   itself, so it starts no run of its own; an existing tag is never moved, and a version that already has a release
   is skipped), writes one `SHA256SUMS` and runs `gh release create`. The notes are written from the run itself: the channel, the commit, the version, a table of every file with its size and checksum, whether the APK got the shared signing key or a throwaway one, and the standing caveats, followed by GitHub's generated list of changes since the previous release. Pushes
   to `dev` and any tag with a `-` in it are pre-releases.

Every push to `main` is a release and every push to `dev` a pre-release, tagged with the computed version. To release by hand, push a tag `vX.Y.Z` (or `vX.Y.Z-rc1`); the `version` job fails the run if the tag is not the version GitVersion computes for that commit. There is no version to bump in the tree.

## Versions

The version is GitVersion's, from the git tags and `GitVersion.yml`. On `main` it is the next patch after the latest
tag (a commit after `v0.1.0` is `0.1.1`; once CI tags it, the next is `0.1.2`); on `dev` it is a pre-release of that,
such as `0.1.1-dev.3`. A tagged commit is the tag's version. CI and releases pass it to every build as
`OPENCARDEV_VERSION`:

- Rust: `opencardev_core::VERSION` reads it at compile time and falls back to the crate version. The command line
  (`opencardev --version`) and the Android app (`core_version()`) both report it.
- Android: `versionName` is `OPENCARDEV_VERSION` and `versionCode` is `OPENCARDEV_VERSION_CODE` (the commit count).
- Desktop: `build-desktop.sh` hands it to Tauri as the window's version.
- `tools/docker/package.sh` names each archive with it.

The `0.0.0` in `Cargo.toml`, `desktop/Cargo.toml` and `build.gradle.kts` is only what a local build without
`OPENCARDEV_VERSION` reports; it is not the release version. To get CI's version locally, run GitVersion (or set
the variable by hand) before the build script, for example `OPENCARDEV_VERSION=0.1.1-dev.3 bash tools/docker/build-android.sh`.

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
the key: losing it means every installed copy must be uninstalled once. Both APKs (debug and release) use the key. The release
build is not minified and not a store build.

## Signing the Windows programs

`package.sh` signs `opencardev.exe` and `opencardev-desktop.exe` with `osslsigncode` (in the Windows images) when it
is given a code-signing key; `WebView2Loader.dll` is Microsoft's and is left alone. It signs before it writes
`SHA256SUMS`, so the checksums cover the signed programs, and it checks that a signature is present. The signature is
SHA-256 with an RFC 3161 timestamp (`http://timestamp.digicert.com` unless `OPENCARDEV_SIGN_TIMESTAMP_URL` says
otherwise), so it stays valid after the certificate expires. The timestamp is the one thing that makes a signed archive
differ between builds. Without a key the programs are built unsigned and nothing fails.

The key is a PKCS#12 (`.pfx`) file and its password:

- Locally, from WSL: `OPENCARDEV_SIGN_PFX=/path/codesign.pfx OPENCARDEV_SIGN_PASSWORD=... docker compose run --rm --build cli-windows-x64`.
  The file is mounted read-only at `/signing/codesign.pfx` (compose mounts `/dev/null` there when none is set).
- On GitHub, the repository secrets `WINDOWS_SIGN_PFX_BASE64` (`base64 -w0 codesign.pfx`) and `WINDOWS_SIGN_PASSWORD`.
  Pull requests never get them. The release notes say whether the Windows programs were signed.

**Not chosen yet: the certificate.** Nothing is signed on GitHub until one exists. A self-signed certificate proves the
mechanism but does not remove the SmartScreen warning. Most certificate authorities now issue code-signing keys only
on hardware tokens or in their cloud, so they will not give you a `.pfx`; a cloud signing service (for example Azure
Artifact Signing, or SignPath for open-source projects) would need a different signing step in place of `osslsigncode`.
The mechanism is checked on a throwaway self-signed certificate (see the commit that added it); it has not signed a real
release.

**Limits.** The workflow has run on GitHub several times (2026-12-03 to 2026-12-05). The first runs failed because the build scripts are committed without the executable bit; once they were called through `bash` and `sh`, all jobs passed, and the first tag run (`v0.1.0`) passed too, including the release job, which published the five packages, the debug APK and `SHA256SUMS`. The APK is a debug build; until the signing secrets above are set it is signed with a throwaway key. Not built: the CLI for Linux arm64, the desktop for
macOS or arm64, the loopback gate (it needs the firmware repository's driver) and the phone `androidTest`s. There are
no caches, so runs are slow, and the build is not checked for byte-for-byte reproducibility. The desktop image's apt
packages are not version-pinned. `WebView2Loader.dll` is Microsoft's, under Microsoft's terms, which have not been
checked. Only the Android app has run on a vehicle (2026-12-08 and 2026-12-09); the packages built here for the command line and the desktop window have not.
