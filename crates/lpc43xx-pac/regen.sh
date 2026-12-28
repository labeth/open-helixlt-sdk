#!/bin/sh
# Regenerate src/m4, src/m0 and device-{m4,m0}.x from NXP's LPC43xx.svd plus patches/.
# usage: ./regen.sh /path/to/LPC43xx.svd (scripts/registers.sh fetches the file and calls this)
# Input: Keil.LPC4300_DFP 2.10.2 (https://www.keil.com/pack/), SVD/LPC43xx.svd, sha256 in SVD.sha256.
# Tools: svd2rust 0.37.1, svdtools 0.5.0, form 0.13.0, rustfmt.
set -eu
SVD=$(realpath "$1")
cd "$(dirname "$0")"
WANT=$(cut -d' ' -f1 SVD.sha256)
GOT=$(sha256sum "$SVD" | cut -d' ' -f1)
[ "$WANT" = "$GOT" ] || { echo "SVD sha256 $GOT differs from SVD.sha256 ($WANT)"; exit 1; }
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
for V in m4 m0; do
  printf '_svd: %s\n_include:\n  - %s\n' "$SVD" "$PWD/patches/$V.yaml" > "$TMP/$V.yaml"
  svdtools patch "$TMP/$V.yaml" "$TMP/$V.svd"
  mkdir -p "$TMP/$V"
  (cd "$TMP/$V" && svd2rust --target cortex-m --field-names-for-enums -i "$TMP/$V.svd" 2>/dev/null)
  # Nest the generated crate as module `device` (see src/lib.rs): drop crate-level attributes
  # and point crate paths at the module.
  sed -i -e 's/# ! \[no_std\]//' -e 's/# ! \[cfg_attr (docsrs , feature (doc_cfg))\]//' \
    -e 's/crate ::/crate::device::/g' -e 's/crate::/crate::device::/g' \
    -e 's/crate::device::device::/crate::device::/g' "$TMP/$V/lib.rs"
  rm -rf "src/$V"; mkdir -p "src/$V"
  form -i "$TMP/$V/lib.rs" -o "src/$V" >/dev/null 2>&1
  mv "src/$V/lib.rs" "src/$V/mod.rs"
  cp "$TMP/$V/device.x" "device-$V.x"
done
find "src/m4" "src/m0" -name '*.rs' -exec rustfmt --edition 2021 {} +
echo "regenerated src/m4 src/m0"
