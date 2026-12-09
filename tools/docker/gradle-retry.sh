#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-only
# Runs ./gradlew with the given arguments and runs it again when it failed because a plugin
# or dependency could not be downloaded. CI starts with an empty Gradle cache, so one failed
# fetch (seen on 2026-12-08 and 2026-12-09: the Kotlin Compose plugin "was not found" although
# it resolves on Maven Central and the plugin portal) failed the whole job within 16 seconds.
#
# Only a download failure is retried. A compile error or a failing test is not, so a real
# failure is reported once and is never run again until it passes.
#
# Run from the android/ directory inside the build container:  sh gradle-retry.sh <gradle args>
attempts=5
pause=30
log=$(mktemp)
trap 'rm -f "$log" "$log.rc"' EXIT

# Patterns Gradle prints when it could not fetch something, not when the build itself failed.
download_failure='was not found in any of the following sources|Could not resolve |Could not GET |Could not HEAD |Could not download |Read timed out|Connect timed out|Connection reset|Remote host terminated|Premature end of Content-Length'

n=1
while :; do
    # The exit status goes through a file so the output still streams while it is also kept.
    # Through sh: gradlew is not executable in the repository.
    { sh ./gradlew "$@"; echo $? >"$log.rc"; } 2>&1 | tee "$log"
    rc=$(cat "$log.rc")
    [ "$rc" -eq 0 ] && exit 0
    if [ "$n" -ge "$attempts" ] || ! grep -Eq "$download_failure" "$log"; then
        exit "$rc"
    fi
    echo "== Gradle could not download something (attempt $n of $attempts); retrying in ${pause}s" >&2
    n=$((n + 1))
    sleep "$pause"
done
