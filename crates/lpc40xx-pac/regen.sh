#!/bin/sh
# ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-PAC
# TRLC-LINKS: REQ-SDK-001
#
# Regenerate src/lpc407x and src/lpc178x from NXP's public SVD files plus the patches in patches/.
#
#   ./regen.sh <LPC408x_7x.svd> <LPC178x7x.svd>
#
# scripts/registers.sh fetches the files and calls this.
#
# svd2rust runs with --field-names-for-enums: the SVDs name every enumeratedValues set "ENUM".
# The SVDs come from the CMSIS packs Keil.LPC4000_DFP 2.2.2 (SVD/LPC408x_7x.svd) and
# Keil.LPC1700_DFP 2.7.2 (SVD/LPC178x7x.svd), https://www.keil.com/pack/. They are not kept in
# this repository; svd.sha256 pins the exact files. Tools: svd2rust 0.37.1, svdtools 0.5.0,
# form 0.13.0, rustfmt.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
[ $# -eq 2 ] || { echo "usage: $0 <LPC408x_7x.svd> <LPC178x7x.svd>" >&2; exit 2; }
svd407=$(realpath "$1")
svd178=$(realpath "$2")

check() { # file expected-sha256
    got=$(sha256sum "$1" | cut -d' ' -f1)
    [ "$got" = "$2" ] || { echo "$1: sha256 $got, expected $2 (see svd.sha256)" >&2; exit 1; }
}
check "$svd407" "$(grep ' LPC408x_7x.svd$' "$here/svd.sha256" | cut -d' ' -f1)"
check "$svd178" "$(grep ' LPC178x7x.svd$' "$here/svd.sha256" | cut -d' ' -f1)"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

gen() { # variant svd
    v=$1
    mkdir -p "$tmp/$v"
    cat > "$tmp/$v/device.yaml" <<EOF
_svd: "$2"
_include:
  - "$here/patches/common.yaml"
  - "$here/patches/syscon-$v.yaml"
  - "$here/patches/iocon-$v.yaml"
EOF
    svdtools patch "$tmp/$v/device.yaml" "$tmp/$v/patched.svd"
    (cd "$tmp/$v" && svd2rust -m --field-names-for-enums --target cortex-m -i patched.svd >/dev/null 2>&1)
    # As a module of this crate: drop the inner doc attribute and re-root `crate::` paths.
    sed -e '1{/^# ! \[doc/d}' -e "s/crate ::/crate :: $v ::/g" "$tmp/$v/mod.rs" > "$tmp/$v/lib.rs"
    rm -rf "$here/src/$v"
    form -i "$tmp/$v/lib.rs" -o "$here/src/$v" >/dev/null 2>&1
    mv "$here/src/$v/lib.rs" "$here/src/$v/mod.rs"
    cp "$tmp/$v/device.x" "$here/device-$v.x"
    find "$here/src/$v" -name '*.rs' -exec rustfmt --edition 2021 {} +
}

gen lpc407x "$svd407"
gen lpc178x "$svd178"
echo "regenerated src/lpc407x src/lpc178x"
