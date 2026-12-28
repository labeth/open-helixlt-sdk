# Continuous integration

`.github/workflows/ci.yml` runs on every push to `main` and on pull requests, with
`permissions: contents: read`. Jobs:

| job | what |
|---|---|
| `rust` | `cargo fmt --check` on this workspace's own packages (not the siblings' path dependencies), `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `scripts/lint.sh views` (what the default features leave out: the host drivers of helixlt-bsp, the M0 and LPC178x views) on Rust 1.94.0 (`RUST_VERSION`) |
| `deny` | cargo-deny (`DENY_VERSION`): `cargo deny check` (advisories, licences, bans, sources) against `deny.toml` (this repository's licence allow-list), and the licences of `fuzz/` |
| `formal` | calls `formal.yml` (Quint model checking, docs/formal-verification.md); uploads `formal/test-results/formal.json` as the artifact `formal-results` |
| `model` | after `formal` (also when it failed): downloads `formal-results` into `model/test-results/` so the formal checks count as verification results; builds the engineering-model-go CLIs at a pinned commit and runs `model/generate.sh` (validation at the model's tier) and uploads the rendered documentation as the artifact `model-docs` with the sibling models in a workspace file (`EMG_COMMIT`; engdoc composes the sibling models and is the gate, engtrace and engview read a copy without the cross-model references, see model/generate.sh) |
| `model` (code health steps) | `enghealth scan --fail-on-error` at tier product (every file 10.0 or covered by the committed baseline `model/health-baseline.json`, ADR-SDK-HEALTH-BASELINE) and `enghealth check` of the change against its base revision (a new or worsened finding fails) |
| `model` (Quint steps) | `ENGQUINT=run|both model/generate.sh`: before the validation `engquint check` checks every behavior machine of the model (the committed modules `model/generated/quint/*.qnt` must match the model, drift fails; each invariant is simulated with `quint run` on every push, and also proved to depth 10 with `quint verify` (Apalache, Java 21) on the weekly and manual runs); the toolchain is the engine's pinned Quint 0.33.1 and Apalache 0.62.4 (`scripts/install-quint-toolchain.sh` of engineering-model-go at `EMG_COMMIT`); the evidence `model/test-results/quint-formal.json` feeds the trace |
| `kani` | weekly and manual: `scripts/kani.sh --check` (Kani 0.68.0); records each crate's run with `engkani record` and fails when `model/generated/kani/results.json` differs from the committed record |

The register code of `lpc43xx-pac` and `lpc40xx-pac` is not in the repository. Every job that builds
it runs `scripts/registers.sh` first, which fetches NXP's files from keil.com, checks them and makes
the code; packs and tools are kept in a cache. Without network: `REGISTERS_PACKS=DIR` takes the
packs from a folder.

## Sibling repositories

The workspace and the model depend on the sibling repositories, which are public. Every job checks
them out next to this repository with `actions/checkout`, without a key or another secret:
`open-helixlt-sim`, `open-sharc-toolchain`,
`open-helixlt-sounds`, `open-helixlt-firmware`.

The compiler is checked out at `TOOLCHAIN_REF`, the commit in the firmware's
`dsp/TOOLCHAIN_PIN`; change both together. Actions of others are named by commit, with the version
beside it, and every job has a time limit of at least twice what it took on our own computer.

Credentials are not persisted in the checkouts (`persist-credentials: false`). Cargo builds are
cached with `Swatinem/rust-cache`.

## Per push and weekly

Pushes and pull requests run lint, unit tests, policy, licences and the model. The heavy jobs (Miri,
Kani, fuzz, coverage and the formal checks) run on the weekly schedule and by hand on a branch
(`workflow_dispatch`), before a piece goes to `main` (ADR-SDK-CI-MINUTES).
`scripts/test_reachable.py` fails when no job calls one of the scripts, or runs the tests of one of
the Rust workspaces; it names the scripts that a person runs, with the reason. The policy test
`workflow_files_parse` fails if a workflow file is not valid YAML, because GitHub then runs nothing.

## Known to fail

On 28 December 2026 these are red.

| Check | Where it runs | Why |
|---|---|---|
| `lint.sh ratchet` | every push | `helixlt-bsp`, `lpc43xx-hal`, `hxpkg` and `hxupdate` have more casts, indexing and unchecked arithmetic than the committed counts in `lint-ratchet.toml` |
| `model`, validation | every push | REQ-SDK-525 and REQ-SDK-548 to 558 are drafts that nobody has approved. Some use terms that the catalogue does not know or have more than one "shall", and the catalogue's state CST-OWN-UPDATE-MODE is used by nothing yet. The job stops here, so what comes after it does not run |
| `model`, code health | every push | 138 findings that the committed baseline does not hold, 127 of them already in the state that the firmware pins (the first commit) and 11 since, in files below the floor of 10.0, most of them in `hxupdate`, `helixlt-bsp` and `lpc43xx-hal` |
