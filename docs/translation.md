# Messages and translation

Every sentence the three frontends show for a result comes from one place, so the same input gives
the same text in the command line, the Android app and the desktop window, and a second language
is a matter of adding a table, not of rewriting callers. Only English exists today. This page is
what to know before writing or changing a message. The rules for contributors are in the
workspace `agent.md` ("Translation rules").

## Where text lives

| Kind of text | Where | Translated by |
|---|---|---|
| Text Rust produces: failures, results, confirmations, plan lines | `crates/present`; failures are in the catalogue, `crates/present/src/message.rs` | a new `Locale` and a new `render` arm |
| Android's own words (buttons, headings, notices) | `android/app/src/main/res/values/strings.xml` | Android's resource system (`values-<locale>/strings.xml`) |
| The desktop window's own words | the `STRINGS` object in `desktop/ui/strings.js` (loaded before `app.js`) | a second object per language, chosen from `navigator.language` (not built: only English exists) |

Only the failures are in the catalogue so far. The other `present` modules (find-ECU lines, DTC
lines, scan cards, plan and confirmation text) still write English directly and move over one at a
time. Until one moves, its lines do not follow the locale.

## The catalogue

A `Message` is a stable id and its typed parameters. `Message::render(locale)` gives the text;
`Message::log_line()` gives the id and the raw parameters. A failure is a `FailureMessage`: what
happened, and where there is something the user can do, a next step, which the locale joins
("lead. Next: step" in English).

- **Ids are never shown to the user.** They name a message in logs and bug reports:
  `failure.adapter.reported line="BUS BUSY after 0100"`, `next.transport.disconnected`. An id is
  stable; renaming one changes what old logs mean.
- **Logs record the id and the raw parameters, never the translated text**, so a log reads the
  same whatever language the user saw. The CAN monitor log's last line on failure is
  `# capture failed: failure.timeout` (`docs/can-monitoring.md`).
- **Parameters are never translated:** the adapter's own line (`BUS BUSY after 0100`), hex values
  and names stay as they arrive.
- **Do not build a sentence from translated halves in a frontend.** The lead and the next step are
  joined inside the catalogue.

## Locales

| Locale | Tag | What it is |
|---|---|---|
| `EnglishUs` | `en-US`, `en`, and any tag with no translation | The default, and what the text was written in |
| `EnglishGb` | `en-GB` | The same words with British spelling where they differ. Today only "authorised" and "authorisation" differ in the Rust messages; a test fails if anything else does |
| `Pseudo` | `en-XA` | Not a language: the English with accented letters and the whole message in brackets, parameters untouched. For finding text that bypassed the catalogue |

`Locale::from_tag` takes a BCP 47 tag (Android's `Locale.toLanguageTag()`, the webview's
`navigator.language`) and also accepts `en_GB`. `Locale::from_posix_environment` reads `LC_ALL`,
`LC_MESSAGES` and `LANG`, so `LANG=en_GB.UTF-8` selects British English for the command line.

## How the locale reaches each frontend

- **Android:** `appLocaleTag()` (`Locale.getDefault().toLanguageTag()`) is the one place the app
  reads the phone's language. It is passed with every FFI call that words a failure
  (`describeFailure`, `parseMonitorSettings`, `describeMonitor`, `dtcResultLines`,
  `elm327ScanCurrentData`, `describeEcuAnswer`).
- **Command line:** the environment, read once through `opencardev_commands::output_locale()`.
- **Desktop window:** the page calls the `set_language` command with `navigator.language` at
  start-up, which calls `opencardev_commands::set_output_locale`. Only the first call counts. The
  command changes no adapter or bus state.

The command line and the desktop window set the locale once per process because
`Failure::from(CoreError)` words a failure where there is no room for an argument. Everything else
takes the locale as an argument.

## Adding a message

1. Add a variant to `Message` (an id and its parameters), its id in `Message::id`, its raw form in
   `log_line`, and its English in `english`. A test fails to build until every variant has a sample.
2. Choose it in `failure.rs` (or the module that owns the text), never in a frontend.
3. Test the whole rendered string. British spelling: if the English uses a word spelt differently
   in Britain, give `EnglishGb` its form (`style.british`); a test lists the messages that differ.
4. If a Rust function now words a failure, it takes a `Locale`; an FFI export takes a tag string.

## Adding a language

1. Add a `Locale` variant and a branch in `Locale::from_tag`.
2. Add its arm to `Message::render` and `FailureMessage::render`. The compiler lists the messages
   still to translate.
3. Android: add `res/values-<locale>/strings.xml`. Desktop: add that language's strings object.
4. The wording is technical and safety-adjacent: "run Test adapter" and "do not connect to a
   vehicle" must keep their meaning. Have it checked by someone who reads both languages.

No localisation framework is used. Add one only when a language needs plurals or gender.

## Checking it on a device

Set the phone's language to the `en-XA` developer locale (it appears in the language list once
Developer options are on). Every failure worded by Rust shows accented and in brackets; plain English there is a
message that did not come through the catalogue. This check has not been run on a phone yet; the
tests cover the same path with the tag `en-XA` through the FFI.

## What guards it

- `crates/present` tests: unique lower-case ids, English for every message, log lines carry ids
  and raw parameters, the en-US and en-GB difference, the pseudo-locale, tag and environment
  parsing.
- `NoHardCodedUiTextTest` (Android): fails on a string literal in a Compose text call.
- `EnglishGbStringsTest` (Android): every en-GB entry has an original, differs from it and keeps
  its placeholders; a string with an American spelling needs an en-GB entry.
- Desktop shell tests (`desktop/src/main.rs`): fail on a literal assigned to the page, on text in
  `index.html`, and on a `STRINGS` key that is unused or missing.

## Limits

- Left in code on purpose: the Android `AdapterUse` keys, the `DEBUG_LOG_*` and
  `MONITOR_ADAPTER_LABEL` constants (Rust compares or logs them), the field-name labels passed to
  the Rust parsers, and the native window title (`desktop/tauri.conf.json`).
- The desktop window has no word that differs in British English yet, so it has no en-GB strings
  object.
- Usage errors from the command line's own argument parser, and the monitor form's field messages
  ("bit rate takes ..."), are English text outside the catalogue.
