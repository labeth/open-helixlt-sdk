#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Miri (undefined-behaviour checker) on the host tests of the crates with unsafe: the HALs (the
# M4/M0 mailbox over shared memory, DMA descriptor handling) and helixlt-bsp's host drivers (the
# DSP link built in place in a MaybeUninit slot). Register access itself (PAC pointers) is not
# exercised on the host.
# Usage: scripts/miri.sh   (toolchain: $MIRI_TOOLCHAIN, default nightly)
set -eu
cd "$(dirname "$0")/.."
TC=${MIRI_TOOLCHAIN:-nightly}
export MIRIFLAGS="${MIRIFLAGS:-} -Zmiri-strict-provenance"
nice cargo "+$TC" miri test -p lpc43xx-hal --lib
nice cargo "+$TC" miri test -p lpc40xx-hal --lib
# helixlt-bsp: only the host drivers have unsafe; the protocol tests are long simulations without it
nice cargo "+$TC" miri test -p helixlt-bsp --features host --lib -- host::
