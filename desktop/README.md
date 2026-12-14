# OpenCarDev-Diag desktop

A Tauri 2 window over the `opencardev-gui` backend. Read-only: adapter list, info and voltage, a DID
read, trouble codes, current data, find ECUs, a TesterPresent scan, a listen-only CAN monitor with a log
(`docs/can-monitoring.md`) and a terminal limited to the
read-only allow-list. Every send is planned by the backend, shown in a dialog and run only after
the user confirms, by plan id.

This crate is its own Cargo workspace with its own `Cargo.lock`, so the Tauri and webview crates stay
out of the main lockfile and the core graph (`tools/docker/check-core-deps.sh` enforces the other
direction). The backend (`crates/gui`) holds every check, sentence and result; `ui/` only renders
and forwards, and `src/main.rs` only forwards. Tests in `src/main.rs` keep the registered commands,
the script's calls, the capability file and the page's content in line with `opencardev_gui::COMMANDS`.

The window's own words are in the `STRINGS` object in `ui/strings.js`, loaded before `ui/app.js`; `index.html` holds no
English (elements carry `data-text` keys that `fillStrings()` fills at start-up), and tests fail on a
literal set outside `STRINGS` or on a key that is unused or missing. The page calls the `set_language`
command once with `navigator.language`, so the backend words results in that language
(`docs/translation.md`). The native window title is in `tauri.conf.json`, not in `STRINGS`.

## Build and package (Docker, in WSL)

```sh
mkdir -p build/docker
docker compose run --rm --build desktop-linux      # x86_64 Linux: fmt, clippy, tests, build, package
docker compose run --rm --build desktop-windows    # x86_64 Windows (gnu): build, package
```

The archives land in `build/docker/`: `opencardev-desktop-<version>-linux-x86_64.tar.gz` and
`opencardev-desktop-<version>-windows-x64.zip` (the exe, `WebView2Loader.dll`, `LICENSE`, `README.txt`,
`THIRD-PARTY-NOTICES.txt`, `SHA256SUMS`). They have no installer, and the Windows programs are signed only when the build had a signing certificate (see `docs/building-and-release.md`). The scripts are
`tools/docker/build-desktop.sh` and `tools/docker/package.sh` (`package-desktop.sh` calls it); `desktop/Cargo.lock` changes only
with `OPENCARDEV_UNLOCKED=1`.

## Not shown by the build

The build proves the program compiles, links and passes its host tests. It does not prove the window
opens, the page's script runs, a driver loads or an adapter answers. A 64-bit program cannot load a
32-bit J2534 driver: the adapter list marks those as unusable.
