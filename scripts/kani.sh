#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Kani proof harnesses (`#[cfg(kani)] #[kani::proof]`): bounds of the M4/M0 mailbox (lpc43xx-hal), the
# SPSC ring indices and DSP slot windows (helixlt-bsp), the Fletcher pair of update packages (hxpkg) and
# the update protocol's frame and request decoding (hxupdate; proof code only). docs/unsafe-audit.md lists
# what each proof backs. Tool version: docs/static-analysis.md (Kani 0.68.0).
# Each crate's run is recorded with `engkani record` in model/generated/kani/results.json (committed): the
# engineering model counts a harness as proof only with a current, passing, non-vacuous recorded run.
# Usage: scripts/kani.sh            run and record (then commit model/generated/kani/results.json)
#        scripts/kani.sh --check    run, record, and fail if the record differs from the committed one
set -eu
cd "$(dirname "$0")/.."
log=$(mktemp -d); trap 'rm -rf "$log"' EXIT
run() { # crate dir, cargo kani flags
    c=$1; shift
    echo "== cargo kani $c $*"
    (cd "crates/$c" && nice cargo kani "$@") >"$log/$c.log" 2>&1 || { tail -40 "$log/$c.log"; exit 1; }
    grep -E '^(Checking harness|VERIFICATION|Complete)' "$log/$c.log" || true
    engkani record --model model/engmod.yml --crate "crates/$c" --log "$log/$c.log"
}
run hxpkg
run hxupdate
run lpc43xx-hal
run helixlt-bsp --features host
if [ "${1:-}" = --check ]; then
    git diff --exit-code -- model/generated/kani/results.json
fi
