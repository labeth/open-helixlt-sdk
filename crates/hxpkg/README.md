# hxpkg

<!-- ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG -->
<!-- ENGMODEL-LINKS: IF-SDK-PACKAGE, DO-SDK-PACKAGE -->

Reader, verifier, linter and builder for Helix LT update packages (`open-helixlt` spec 01).

## Coverage

| area | status | source |
|---|---|---|
| IFF `FORM`/`L6FF` container, missing final pad accepted and reproduced | done | spec 01 §1 |
| `HEAD`, `dinf` constants, inflated size, MD5 | done | spec 01 §1–2 |
| archive header, records, word swap | done | spec 01 §3–4 |
| record CRC-32 (in-memory form) | done | spec 01 §6 |
| record +0x14 Fletcher pair (header sector + image) | done | spec 01 §4/§6, spec 08 §7.5 |
| host image header (magic, length, CRC 0x34..end, format 2, 0x20..0x33 zero, ≤ 4 MiB) | check + fix | spec 02 §4.1, spec 01 §6, spec 08 §7.4 |
| panel image header (magic, words, checksum, vector signature, CRP words) | check + fix | spec 06 §2.1, UM10562 CRP |
| partition map and capacities, record 9 read extent | done | spec 09 §2.1 |
| build from images + TOML manifest; extract to the same | done | — |
| byte-identical rebuild (reuse of the compressed stream) | done | spec 01 §1 |
| development packages: own records 0–3 + placeholders (`devpkg::build`), simulator only | done | — |

Not modelled: the file-name hex suffix (spec 01 §7, meaning unknown); content of data records.

## Lints (`hxpkg lint`)

`structure`, `kind`, `size`, `incomplete`, `host-image` (for a unit also header word 0x18: not 0,
and for an image of ours the baseline's), `twin` (records 0/1 must be identical
valid host images; for a unit record 1 is never an image of ours, and record 0 alone needs a
baseline that shows record 1), `panel-image`, `panel-version` (record 3 header version must equal the
unit's panel version, given by `--unit-panel-version` or taken from the `--baseline` package's
record 3, as the update service cannot report it; unknown = error for a device target),
`record3` (a change against the baseline package is refused unless `--force-record3`), `host-records` (records 0/1 replace the host firmware and update mode: allowed only if identical to the baseline, or for a host image declaring the spec 08 §7 service with the gate's evidence), `word-count` (descriptor N must be
(size + 0x200) / 4 and at least 0x80, spec 08 §7.4), `placeholder` (all-zero images of at most
64 bytes from `lint::placeholder`: info for the simulator, error for a unit), and `note`
(record 9 read extent).

## Commands

    hxpkg info|verify PKG
    hxpkg lint PKG [--device] [--unit-panel-version 0x…] [--baseline PKG] [--force-record3]
    hxpkg extract PKG DIR [--reuse-stream]
    hxpkg build DIR/manifest.toml -o OUT.hxf
    hxpkg rebuild PKG [-o OUT]
    hxpkg fix-image host|panel IN OUT
    hxpkg rescue-package IMAGE --vendor PKG --out-dir DIR   # record 0 alone, and its way back

Tests use synthetic images only. The check against a vendor package runs outside this
repository.
