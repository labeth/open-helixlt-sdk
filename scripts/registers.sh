#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-PAC
# TRLC-LINKS: REQ-SDK-001
#
# Make the register-access code of lpc43xx-pac and lpc40xx-pac. It is not in the repository: the
# SVD files it is made from come without a clear licence (docs/open-questions.md). So this script
# fetches NXP's files from their source, checks them, and runs regen.sh of both crates.
#
#   scripts/registers.sh            before the first build, and after a change of the patches;
#                                   does nothing when the code is there and is the recorded one
#   scripts/registers.sh --update   record the result after a change of patches, packs or tools
#
# Environment:
#   REGISTERS_PACKS  a folder with the three .pack files: they are taken from there, not from the
#                    network, and checked the same way
#   REGISTERS_CACHE  where packs and tools are kept (default ~/.cache/open-helixlt-registers)
set -euo pipefail
cd "$(dirname "$0")/.."
record=scripts/registers.sha256
cache=${REGISTERS_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/open-helixlt-registers}
rust=1.94.0 # its cargo builds the tools and its rustfmt lays out the code, whatever toolchain is active
source=https://www.keil.com/pack
tools=(form@0.13.0 svdtools@0.5.0 svd2rust@0.37.1)
# pack, its SHA-256, the SVD file in it (checked by regen.sh)
packs=(
    "Keil.LPC4300_DFP.2.10.2 2913f12d7f6087879fb9635fc7249c321db1cca85ae6c788949a9c9c77c5eed4 LPC43xx.svd"
    "Keil.LPC4000_DFP.2.2.2 06fd68a4cba086665da834fbd5a08e049bf6a5ecfdc3db55d58590db59991e15 LPC408x_7x.svd"
    "Keil.LPC1700_DFP.2.7.2 6de5a2386ae9f54b115a7146744d4de4297a4130803bf20ce7dd8be5c36dafe2 LPC178x7x.svd"
)
pac43=crates/lpc43xx-pac pac40=crates/lpc40xx-pac
generated=("$pac43"/{src/m4,src/m0,device-m4.x,device-m0.x}
    "$pac40"/{src/lpc407x,src/lpc178x,device-lpc407x.x,device-lpc178x.x})

fail() {
    echo "registers.sh: $*" >&2
    exit 1
}

digest() { # one SHA-256 over names and contents of the files under the paths given
    find "$@" -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum | cut -d' ' -f1
}

state() { # what the code is made from, and the code
    local inputs
    inputs=$({
        printf '%s\n' "$rust" "${tools[@]}" "${packs[@]}"
        digest "$pac43"/{patches,regen.sh,SVD.sha256} "$pac40"/{patches,regen.sh,svd.sha256}
    } | sha256sum | cut -d' ' -f1)
    echo "inputs $inputs"
    echo "code $(digest "${generated[@]}" 2>/dev/null || true)"
}

fetch() { # NAME SHA256: the pack's path, once its checksum is right
    local file
    if [ -n "${REGISTERS_PACKS:-}" ]; then
        file=$REGISTERS_PACKS/$1.pack
        [ -f "$file" ] || fail "$file is missing (REGISTERS_PACKS is set: nothing is fetched)"
    else
        file=$cache/$1.pack
        if [ ! -f "$file" ]; then
            curl -fsSL --retry 3 --connect-timeout 30 --max-time 600 -o "$file.part" "$source/$1.pack" ||
                fail "cannot fetch $source/$1.pack; the register code was not made. Try again later, or put the pack in a folder and set REGISTERS_PACKS to it"
            mv "$file.part" "$file"
        fi
    fi
    if ! echo "$2  $file" | sha256sum --quiet --check - >&2; then
        [ -n "${REGISTERS_PACKS:-}" ] || rm -f "$file"
        fail "$1.pack is not the recorded file (SHA-256); it is not used"
    fi
    echo "$file"
}

make_code() {
    local t line name sum svd file
    rustup run "$rust" rustfmt --version >/dev/null 2>&1 ||
        rustup toolchain install "$rust" --profile minimal --component rustfmt ||
        fail "cannot install the Rust toolchain $rust"
    export RUSTUP_TOOLCHAIN=$rust
    for t in "${tools[@]}"; do
        # cargo does nothing when this version is installed there
        cargo install --quiet --locked --root "$cache/tools" "$t" || fail "cannot install $t"
    done
    export PATH="$cache/tools/bin:$PATH"
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    for line in "${packs[@]}"; do
        read -r name sum svd <<<"$line"
        file=$(fetch "$name" "$sum")
        unzip -p "$file" "SVD/$svd" >"$tmp/$svd"
    done
    "$pac43/regen.sh" "$tmp/LPC43xx.svd"
    "$pac40/regen.sh" "$tmp/LPC408x_7x.svd" "$tmp/LPC178x7x.svd"
}

mkdir -p "$cache"
exec {lock}>"$cache/lock"
flock "$lock"
if [ "${1:-}" != --update ] && [ "$(state)" = "$(cat "$record")" ]; then
    echo "register code: up to date"
    exit 0
fi
rm -rf "${generated[@]}" # a build must not go on with old code if anything fails from here
make_code
if [ "${1:-}" = --update ]; then
    state >"$record"
elif [ "$(state)" != "$(cat "$record")" ]; then
    rm -rf "${generated[@]}"
    fail "the code made is not the one recorded in $record; after a change of patches, packs or tools run $0 --update"
fi
echo "register code: made"
