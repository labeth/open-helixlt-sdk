# Static analysis

Every check below runs in CI and locally with one command. Run it before merging to `main`:

    scripts/lint.sh               # everything
    scripts/lint.sh clippy ratchet   # only some steps

A tool that is not installed is skipped locally with a note; CI (`LINT_STRICT=1`) treats a missing
tool as an error. Install the tools once:

    cargo install --locked cargo-deny@0.22.3 cargo-machete@0.9.1 typos-cli@1.40.0 cargo-llvm-cov cargo-fuzz
    pip install --user ruff
    go install github.com/rhysd/actionlint/cmd/actionlint@v1.7.7
    rustup toolchain install nightly-2026-11-26 -c miri,rust-src,llvm-tools-preview

(typos-cli and cargo-machete are pinned to the last releases that build with the project's Rust
1.94.)

## What runs

| Step (`lint.sh`) | Tool | Gate | Configuration |
|---|---|---|---|
| `fmt` | rustfmt | yes | defaults |
| `clippy` | clippy, `-D warnings`, all targets | yes | `[workspace.lints]` in `Cargo.toml`, `clippy.toml` |
| `nostd` | clippy for the embedded targets (`thumbv7em-none-eabihf`, `thumbv6m-none-eabi`) | yes | `NOSTD` in `scripts/lint.sh` |
| `views` | clippy and the tests of the code behind features that are off by default, and of the other chip views | yes | `VIEWS` in `scripts/lint.sh` |
| `ratchet` | clippy with the lints main is not yet clean for, counted per crate | counts may not rise | `lint-ratchet.toml` |
| `deny` | cargo-deny: advisories, licences, bans, sources | yes | `deny.toml` |
| `machete` | cargo-machete: unused dependencies | yes | `machete-allow.txt` |
| `typos` | typos: spelling in code, comments and docs | yes | `typos.toml` |
| `shell` | shellcheck `--severity=warning` on tracked `*.sh` | yes | |
| `python` | ruff on tracked `*.py` | yes | `ruff.toml` |
| `actions` | actionlint on `.github/workflows` | yes | |
| `c` | C: host compile with `-Wall -Wextra -Wconversion -Werror`, clang-tidy, cppcheck | yes | `scripts/c-check.sh`, `.clang-tidy` |

CI also runs, in their own jobs: Kani proof harnesses (`scripts/kani.sh`, weekly and manual;
Kani Rust Verifier 0.68.0 with CBMC 6.11.0; what each proof backs: `docs/unsafe-audit.md`; each run is
recorded with `engkani record` in `model/generated/kani/results.json` and the job fails when the record
differs from the committed one; harnesses: `lpc43xx-hal` mailbox byte offsets,
`helixlt-bsp` SPSC ring, DSP slot windows, `hxpkg` Fletcher pair
(stored form, incremental, zero-word pad), `hxupdate` frame and request decoding and the chunk round trip; proof
code only, under `cfg(kani)`), code health (`enghealth scan` at tier product against the committed
baseline `model/health-baseline.json`, and `enghealth check` of the change against its base, every push), Miri
(`scripts/miri.sh`, nightly), a fuzzing smoke run
(`scripts/fuzz.sh`, nightly, 60 s per target) and a coverage report (`scripts/coverage.sh`, report
only, not a gate). Not every repository has every step; the section at the end lists what applies
here.

### Rust lints

`[workspace.lints]` in the root `Cargo.toml` holds the enforced set; every member crate opts in
with `[lints] workspace = true` (generated crates such as the PACs do not). The set:

- `unsafe_op_in_unsafe_fn` (deny), `clippy::missing_safety_doc` (deny), and the raw-pointer cast
  lints (`ptr_as_ptr`, `ptr_cast_constness`, `borrow_as_ptr`, `as_ptr_cast_mut`,
  `transmute_ptr_to_ptr`), `mem_forget`: unsafe hygiene.
- `unused_qualifications`, `dbg_macro`, `todo`: leftovers.
- A pedantic subset chosen for likely bugs and costly copies, not style: `checked_conversions`,
  `invalid_upcast_comparisons`, `mut_mut`, `ref_option_ref`, `same_functions_in_if_condition`,
  `trait_duplication_in_bounds`, `zero_sized_map_values`, `copy_iterator`,
  `no_effect_underscore_binding`, `implicit_clone`, `inconsistent_struct_constructor`,
  `large_stack_arrays`, `large_types_passed_by_value`, `manual_assert`.

Blanket `clippy::pedantic` is not enabled: most of its lints are style and would bury the useful
ones.

### The ratchet

`lint-ratchet.toml` lists lints we want but main is not yet clean for (for example
`missing_debug_implementations`, the truncating-cast lints in
register models, `indexing_slicing` / `arithmetic_side_effects` in parsers of outside input), each
with the date it was added, the reason, the crates it applies to, and the number of findings per
crate. `scripts/lint-ratchet.py` fails when a count rises, or a crate without a baseline gets a
finding. It also fails when a count falls and its baseline does not, because the difference would let as
many new findings in. When you fix findings, lower the baselines:

    python3 scripts/lint-ratchet.py --update     # then commit lint-ratchet.toml

A lint whose counts all reach zero moves into `[workspace.lints]` and out of the ratchet.

## Suppressing a finding

Fix the finding if you can. If it is a false positive or the code is right as written, suppress it
at the smallest scope, always with a reason:

- Rust: `#[expect(clippy::cast_possible_truncation, reason = "the field is 12 bits wide (PGR 9-12)")]`
  on the item or statement. Prefer `expect` to `allow`: it warns when the suppression is no longer
  needed.
- `unsafe`: write `// SAFETY: ...` above the block, saying why every requirement of the operation
  holds.
- cargo-deny: an `ignore` entry in `deny.toml` with `reason` (and the date).
- cargo-machete: a line `crate dependency  # reason, date` in `machete-allow.txt` (for example
  a dependency used only through a feature, or whose library name differs from the package name).
- typos: a word in `typos.toml` `[default.extend-words]` (register names, identifiers).
- shellcheck: `# shellcheck disable=SC2086 # reason` on the line before.
- ruff: `# noqa: S108  reason` on the line.
- C (clang-tidy): `// NOLINT(check-name): reason` on the line, or `NOLINTNEXTLINE`.
- C (cppcheck): `// cppcheck-suppress checkId ; reason` on the line before.

Never suppress a whole crate or file to get CI green: add the lint to the ratchet instead.

## In this repository

- Workspace: `.`; the generated PACs (`lpc40xx-pac`, `lpc43xx-pac`) do not inherit the workspace
  lints. `--all-features` is not used: the PAC and HAL features are mutually exclusive views
  (`m4`/`m0`, `lpc407x`/`lpc178x`).
- `nostd`: the PACs, HALs, `helixlt-bsp` and `adsp2146x-defs` for each core they run on
  (`thumbv7em-none-eabihf` M4F, `thumbv7em-none-eabi` and `thumbv7m-none-eabi` panel MCU,
  `thumbv6m-none-eabi` M0APP), the panel template and the host templates (`templates/host`).
- Ratchet: `missing_debug_implementations` (all hand-written crates); `cast_possible_truncation` and
  `cast_sign_loss` in the register-level crates (`adsp2146x-defs`, `helixlt-bsp`, the HALs);
  `indexing_slicing` and `arithmetic_side_effects` in the parsers of outside input (`hxpkg`,
  `hxupdate`, `helixlt-bsp`).
- C (`scripts/c-check.sh`): the DSP template and the OHL C library (`templates/dsp`), compiled
  for the host with `-Wall -Wextra -Wconversion -Werror`, clang-tidy and cppcheck; `ohl_test.c`
  under AddressSanitizer and UndefinedBehaviorSanitizer.
- Miri (`scripts/miri.sh`): the host-testable parts of `helixlt-bsp` and the HALs.
- Fuzzing (`fuzz/`, `scripts/fuzz.sh`): update packages and archives (`hxpkg`), the eMMC map,
  update-protocol frames and replies and the OUT-transfer builder (`hxupdate`), OHL frames, panel
  link and USB mass-storage commands (`helixlt-bsp`).
