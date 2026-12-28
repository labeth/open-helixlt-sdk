# Third-party code and formats

## Register descriptions (NXP), not in this repository

The register code of `lpc43xx-pac` and `lpc40xx-pac` is made from three SVD files of the chip
maker. `scripts/registers.sh` fetches them from Keil's public pack server at build time, checks
their SHA-256 and makes the code on your machine.

| pack | file | licence |
|---|---|---|
| `Keil.LPC4300_DFP` 2.10.2 | `LPC43xx.svd` | **no terms stated**: the pack has no licence file |
| `Keil.LPC4000_DFP` 2.2.2 | `LPC408x_7x.svd` | **no terms stated**: the pack has no licence file |
| `Keil.LPC1700_DFP` 2.7.2 | `LPC178x7x.svd` | Apache-2.0 |

All three SVD files carry NXP's "illustrative purposes, AS IS" notice, which grants nothing. So we
do not know that the files of the first two packs, or code made from them, may be passed on, and
we do not pass them on: neither the packs nor the code are in the repository, in a published
package (`publish = false` in every crate) or in the cache or the artifacts of CI. A program that
you build contains what the compiler makes of that code; judge that yourself before you pass a
binary on.

<!-- dependency table: generated from Cargo.lock, do not edit below -->

## Rust dependencies (Cargo.lock)

| crate | version | licence | source |
|---|---|---|---|
| `adler2` | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | https://github.com/oyvindln/adler2 |
| `anstream` | 1.0.0 | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle.git |
| `anstyle` | 1.0.14 | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle.git |
| `anstyle-parse` | 1.0.0 | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle.git |
| `anstyle-query` | 1.1.5 | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle.git |
| `anstyle-wincon` | 3.0.11 | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle.git |
| `arraydeque` | 0.5.1 | MIT/Apache-2.0 | https://github.com/andylokandy/arraydeque |
| `bare-metal` | 0.2.5 | MIT OR Apache-2.0 | https://github.com/japaric/bare-metal |
| `bitfield` | 0.13.2 | MIT OR Apache-2.0 | https://github.com/dzamlo/rust-bitfield |
| `bitflags` | 2.13.2 | MIT OR Apache-2.0 | https://github.com/bitflags/bitflags |
| `block-buffer` | 0.10.4 | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `bumpalo` | 3.20.4 | MIT OR Apache-2.0 | https://github.com/fitzgen/bumpalo |
| `cfg-if` | 1.0.5 | MIT OR Apache-2.0 | https://github.com/rust-lang/cfg-if |
| `clap` | 4.6.10 | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `clap_builder` | 4.6.10 | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `clap_derive` | 4.6.9 | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `clap_lex` | 1.1.2 | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `colorchoice` | 1.0.5 | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle.git |
| `core-foundation` | 0.10.1 | MIT OR Apache-2.0 | https://github.com/servo/core-foundation-rs |
| `core-foundation-sys` | 0.8.7 | MIT OR Apache-2.0 | https://github.com/servo/core-foundation-rs |
| `cortex-m` | 0.7.10 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cortex-m-macros` | 0.7.8 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cortex-m-rt` | 0.7.7 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cortex-m-rt-macros` | 0.7.7 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cpufeatures` | 0.2.17 | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `crc32fast` | 1.5.6 | MIT OR Apache-2.0 | https://github.com/srijs/rust-crc32fast |
| `critical-section` | 1.2.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/critical-section |
| `crypto-common` | 0.1.7 | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `digest` | 0.10.7 | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `embedded-hal` | 0.2.7 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `embedded-hal` | 1.0.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `embedded-hal-nb` | 1.0.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `embedded-io` | 0.6.1 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `equivalent` | 1.0.3 | Apache-2.0 OR MIT | https://github.com/indexmap-rs/equivalent |
| `errno` | 0.3.15 | MIT OR Apache-2.0 | https://github.com/lambda-fairy/rust-errno |
| `flate2` | 1.1.11 | MIT OR Apache-2.0 | https://github.com/rust-lang/flate2-rs |
| `foldhash` | 0.1.5 | Zlib | https://github.com/orlp/foldhash |
| `futures-core` | 0.3.34 | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `futures-task` | 0.3.34 | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `futures-util` | 0.3.34 | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `generic-array` | 0.14.7 | MIT | https://github.com/fizyk20/generic-array.git |
| `hashbrown` | 0.15.5 | MIT OR Apache-2.0 | https://github.com/rust-lang/hashbrown |
| `hashbrown` | 0.17.2 | MIT OR Apache-2.0 | https://github.com/rust-lang/hashbrown |
| `hashlink` | 0.10.0 | MIT OR Apache-2.0 | https://github.com/kyren/hashlink |
| `heck` | 0.5.0 | MIT OR Apache-2.0 | https://github.com/withoutboats/heck |
| `indexmap` | 2.14.2 | Apache-2.0 OR MIT | https://github.com/indexmap-rs/indexmap |
| `io-kit-sys` | 0.5.0 | MIT OR Apache-2.0 | https://github.com/jtakakura/io-kit-rs |
| `is_terminal_polyfill` | 1.70.2 | MIT OR Apache-2.0 | https://github.com/polyfill-rs/is_terminal_polyfill |
| `js-sys` | 0.3.107 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/js-sys |
| `libc` | 0.2.191 | MIT OR Apache-2.0 | https://github.com/rust-lang/libc |
| `linux-raw-sys` | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | https://github.com/sunfishcode/linux-raw-sys |
| `log` | 0.4.35 | MIT OR Apache-2.0 | https://github.com/rust-lang/log |
| `mach2` | 0.5.0 | BSD-2-Clause OR MIT OR Apache-2.0 | https://github.com/JohnTitor/mach2 |
| `md-5` | 0.10.6 | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| `memchr` | 2.8.3 | Unlicense OR MIT | https://github.com/BurntSushi/memchr |
| `miniz_oxide` | 0.9.1 | MIT OR Zlib OR Apache-2.0 | https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide |
| `nb` | 0.1.3 | MIT OR Apache-2.0 | https://github.com/rust-embedded/nb |
| `nb` | 1.1.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/nb |
| `nusb` | 0.2.9 | Apache-2.0 OR MIT | https://github.com/kevinmehall/nusb |
| `object` | 0.39.1 | Apache-2.0 OR MIT | https://github.com/gimli-rs/object |
| `once_cell` | 1.21.4 | MIT OR Apache-2.0 | https://github.com/matklad/once_cell |
| `once_cell_polyfill` | 1.70.2 | MIT OR Apache-2.0 | https://github.com/polyfill-rs/once_cell_polyfill |
| `pin-project-lite` | 0.2.19 | Apache-2.0 OR MIT | https://github.com/taiki-e/pin-project-lite |
| `proc-macro2` | 1.0.107 | MIT OR Apache-2.0 | https://github.com/dtolnay/proc-macro2 |
| `quote` | 1.0.47 | MIT OR Apache-2.0 | https://github.com/dtolnay/quote |
| `rustc_version` | 0.2.3 | MIT/Apache-2.0 | https://github.com/Kimundi/rustc-version-rs |
| `rustix` | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | https://github.com/bytecodealliance/rustix |
| `rustversion` | 1.0.23 | MIT OR Apache-2.0 | https://github.com/dtolnay/rustversion |
| `semver` | 0.9.0 | MIT/Apache-2.0 | https://github.com/steveklabnik/semver |
| `semver-parser` | 0.7.0 | MIT/Apache-2.0 | https://github.com/steveklabnik/semver-parser |
| `serde` | 1.0.230 | MIT OR Apache-2.0 | https://github.com/serde-rs/serde |
| `serde_core` | 1.0.230 | MIT OR Apache-2.0 | https://github.com/serde-rs/serde |
| `serde_derive` | 1.0.230 | MIT OR Apache-2.0 | https://github.com/serde-rs/serde |
| `serde_spanned` | 0.6.9 | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `sha2` | 0.10.9 | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| `simd-adler32` | 0.3.10 | MIT | https://github.com/mcountryman/simd-adler32 |
| `slab` | 0.4.12 | MIT | https://github.com/tokio-rs/slab |
| `strsim` | 0.11.1 | MIT | https://github.com/rapidfuzz/strsim-rs |
| `syn` | 2.0.119 | MIT OR Apache-2.0 | https://github.com/dtolnay/syn |
| `syn` | 3.0.10 | MIT OR Apache-2.0 | https://github.com/dtolnay/syn |
| `tokio` | 1.54.1 | MIT | https://github.com/tokio-rs/tokio |
| `toml` | 0.8.23 | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `toml_datetime` | 0.6.11 | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `toml_edit` | 0.22.27 | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `toml_write` | 0.1.2 | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `typenum` | 1.20.1 | MIT OR Apache-2.0 | https://github.com/paholg/typenum |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | https://github.com/dtolnay/unicode-ident |
| `utf8parse` | 0.2.2 | Apache-2.0 OR MIT | https://github.com/alacritty/vte |
| `vcell` | 0.1.3 | MIT OR Apache-2.0 | https://github.com/japaric/vcell |
| `version_check` | 0.9.5 | MIT/Apache-2.0 | https://github.com/SergioBenitez/version_check |
| `void` | 1.0.2 | MIT | https://github.com/reem/rust-void.git |
| `volatile-register` | 0.2.2 | MIT OR Apache-2.0 | https://github.com/rust-embedded/volatile-register |
| `wasm-bindgen` | 0.2.130 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen |
| `wasm-bindgen-futures` | 0.4.80 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/futures |
| `wasm-bindgen-macro` | 0.2.130 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/macro |
| `wasm-bindgen-macro-support` | 0.2.130 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen/tree/main/crates/macro-support |
| `wasm-bindgen-shared` | 0.2.130 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/shared |
| `web-sys` | 0.3.107 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/web-sys |
| `windows-link` | 0.2.1 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-sys` | 0.61.2 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `winnow` | 0.7.15 | MIT | https://github.com/winnow-rs/winnow |
| `yaml-rust2` | 0.10.4 | MIT OR Apache-2.0 | https://github.com/Ethiraric/yaml-rust2 |
| `zlib-rs` | 0.6.9 | Zlib | https://github.com/trifectatechfoundation/zlib-rs |

## Rust dependencies (fuzz/Cargo.lock)

| crate | version | licence | source |
|---|---|---|---|
| `adler2` | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | https://github.com/oyvindln/adler2 |
| `anstream` | 1.0.0 | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle.git |
| `anstyle` | 1.0.14 | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle.git |
| `anstyle-parse` | 1.0.0 | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle.git |
| `anstyle-query` | 1.1.5 | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle.git |
| `anstyle-wincon` | 3.0.11 | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle.git |
| `arbitrary` | 1.5.0 | MIT OR Apache-2.0 | https://github.com/rust-fuzz/arbitrary/ |
| `bare-metal` | 0.2.5 | MIT OR Apache-2.0 | https://github.com/japaric/bare-metal |
| `bitfield` | 0.13.2 | MIT OR Apache-2.0 | https://github.com/dzamlo/rust-bitfield |
| `bitflags` | 2.13.2 | MIT OR Apache-2.0 | https://github.com/bitflags/bitflags |
| `block-buffer` | 0.10.4 | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `bumpalo` | 3.20.4 | MIT OR Apache-2.0 | https://github.com/fitzgen/bumpalo |
| `cc` | 1.12.0 | MIT OR Apache-2.0 | https://github.com/rust-lang/cc-rs |
| `cfg-if` | 1.0.5 | MIT OR Apache-2.0 | https://github.com/rust-lang/cfg-if |
| `clap` | 4.6.10 | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `clap_builder` | 4.6.10 | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `clap_derive` | 4.6.9 | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `clap_lex` | 1.1.2 | MIT OR Apache-2.0 | https://github.com/clap-rs/clap |
| `colorchoice` | 1.0.5 | MIT OR Apache-2.0 | https://github.com/rust-cli/anstyle.git |
| `core-foundation` | 0.10.1 | MIT OR Apache-2.0 | https://github.com/servo/core-foundation-rs |
| `core-foundation-sys` | 0.8.7 | MIT OR Apache-2.0 | https://github.com/servo/core-foundation-rs |
| `cortex-m` | 0.7.10 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cortex-m-macros` | 0.7.8 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cortex-m-rt` | 0.7.7 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cortex-m-rt-macros` | 0.7.7 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cpufeatures` | 0.2.17 | MIT OR Apache-2.0 | https://github.com/RustCrypto/utils |
| `crc32fast` | 1.5.6 | MIT OR Apache-2.0 | https://github.com/srijs/rust-crc32fast |
| `critical-section` | 1.2.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/critical-section |
| `crypto-common` | 0.1.7 | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `digest` | 0.10.7 | MIT OR Apache-2.0 | https://github.com/RustCrypto/traits |
| `embedded-hal` | 0.2.7 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `embedded-hal` | 1.0.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `embedded-io` | 0.6.1 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `equivalent` | 1.0.3 | Apache-2.0 OR MIT | https://github.com/indexmap-rs/equivalent |
| `errno` | 0.3.15 | MIT OR Apache-2.0 | https://github.com/lambda-fairy/rust-errno |
| `find-msvc-tools` | 0.1.16 | MIT OR Apache-2.0 | https://github.com/rust-lang/cc-rs |
| `flate2` | 1.1.11 | MIT OR Apache-2.0 | https://github.com/rust-lang/flate2-rs |
| `futures-core` | 0.3.34 | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `futures-task` | 0.3.34 | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `futures-util` | 0.3.34 | MIT OR Apache-2.0 | https://github.com/rust-lang/futures-rs |
| `generic-array` | 0.14.7 | MIT | https://github.com/fizyk20/generic-array.git |
| `getrandom` | 0.4.3 | MIT OR Apache-2.0 | https://github.com/rust-random/getrandom |
| `hashbrown` | 0.17.2 | MIT OR Apache-2.0 | https://github.com/rust-lang/hashbrown |
| `heck` | 0.5.0 | MIT OR Apache-2.0 | https://github.com/withoutboats/heck |
| `indexmap` | 2.14.2 | Apache-2.0 OR MIT | https://github.com/indexmap-rs/indexmap |
| `io-kit-sys` | 0.5.0 | MIT OR Apache-2.0 | https://github.com/jtakakura/io-kit-rs |
| `is_terminal_polyfill` | 1.70.2 | MIT OR Apache-2.0 | https://github.com/polyfill-rs/is_terminal_polyfill |
| `jobserver` | 0.1.35 | MIT OR Apache-2.0 | https://github.com/rust-lang/jobserver-rs |
| `js-sys` | 0.3.107 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/js-sys |
| `libc` | 0.2.191 | MIT OR Apache-2.0 | https://github.com/rust-lang/libc |
| `libfuzzer-sys` | 0.4.13 | (MIT OR Apache-2.0) AND NCSA | https://github.com/rust-fuzz/libfuzzer |
| `linux-raw-sys` | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | https://github.com/sunfishcode/linux-raw-sys |
| `log` | 0.4.35 | MIT OR Apache-2.0 | https://github.com/rust-lang/log |
| `mach2` | 0.5.0 | BSD-2-Clause OR MIT OR Apache-2.0 | https://github.com/JohnTitor/mach2 |
| `md-5` | 0.10.6 | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| `memchr` | 2.8.3 | Unlicense OR MIT | https://github.com/BurntSushi/memchr |
| `miniz_oxide` | 0.9.1 | MIT OR Zlib OR Apache-2.0 | https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide |
| `nb` | 0.1.3 | MIT OR Apache-2.0 | https://github.com/rust-embedded/nb |
| `nb` | 1.1.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/nb |
| `nusb` | 0.2.9 | Apache-2.0 OR MIT | https://github.com/kevinmehall/nusb |
| `once_cell` | 1.21.4 | MIT OR Apache-2.0 | https://github.com/matklad/once_cell |
| `once_cell_polyfill` | 1.70.2 | MIT OR Apache-2.0 | https://github.com/polyfill-rs/once_cell_polyfill |
| `pin-project-lite` | 0.2.19 | Apache-2.0 OR MIT | https://github.com/taiki-e/pin-project-lite |
| `proc-macro2` | 1.0.107 | MIT OR Apache-2.0 | https://github.com/dtolnay/proc-macro2 |
| `quote` | 1.0.47 | MIT OR Apache-2.0 | https://github.com/dtolnay/quote |
| `r-efi` | 6.0.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | https://github.com/r-efi/r-efi |
| `rustc_version` | 0.2.3 | MIT/Apache-2.0 | https://github.com/Kimundi/rustc-version-rs |
| `rustix` | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | https://github.com/bytecodealliance/rustix |
| `rustversion` | 1.0.23 | MIT OR Apache-2.0 | https://github.com/dtolnay/rustversion |
| `semver` | 0.9.0 | MIT/Apache-2.0 | https://github.com/steveklabnik/semver |
| `semver-parser` | 0.7.0 | MIT/Apache-2.0 | https://github.com/steveklabnik/semver-parser |
| `serde` | 1.0.230 | MIT OR Apache-2.0 | https://github.com/serde-rs/serde |
| `serde_core` | 1.0.230 | MIT OR Apache-2.0 | https://github.com/serde-rs/serde |
| `serde_derive` | 1.0.230 | MIT OR Apache-2.0 | https://github.com/serde-rs/serde |
| `serde_spanned` | 0.6.9 | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `sha2` | 0.10.9 | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| `shlex` | 2.0.1 | MIT OR Apache-2.0 | https://github.com/comex/rust-shlex |
| `simd-adler32` | 0.3.10 | MIT | https://github.com/mcountryman/simd-adler32 |
| `slab` | 0.4.12 | MIT | https://github.com/tokio-rs/slab |
| `strsim` | 0.11.1 | MIT | https://github.com/rapidfuzz/strsim-rs |
| `syn` | 2.0.119 | MIT OR Apache-2.0 | https://github.com/dtolnay/syn |
| `syn` | 3.0.10 | MIT OR Apache-2.0 | https://github.com/dtolnay/syn |
| `tokio` | 1.54.1 | MIT | https://github.com/tokio-rs/tokio |
| `toml` | 0.8.23 | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `toml_datetime` | 0.6.11 | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `toml_edit` | 0.22.27 | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `toml_write` | 0.1.2 | MIT OR Apache-2.0 | https://github.com/toml-rs/toml |
| `typenum` | 1.20.1 | MIT OR Apache-2.0 | https://github.com/paholg/typenum |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | https://github.com/dtolnay/unicode-ident |
| `utf8parse` | 0.2.2 | Apache-2.0 OR MIT | https://github.com/alacritty/vte |
| `vcell` | 0.1.3 | MIT OR Apache-2.0 | https://github.com/japaric/vcell |
| `version_check` | 0.9.5 | MIT/Apache-2.0 | https://github.com/SergioBenitez/version_check |
| `void` | 1.0.2 | MIT | https://github.com/reem/rust-void.git |
| `volatile-register` | 0.2.2 | MIT OR Apache-2.0 | https://github.com/rust-embedded/volatile-register |
| `wasm-bindgen` | 0.2.130 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen |
| `wasm-bindgen-futures` | 0.4.80 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/futures |
| `wasm-bindgen-macro` | 0.2.130 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/macro |
| `wasm-bindgen-macro-support` | 0.2.130 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen/tree/main/crates/macro-support |
| `wasm-bindgen-shared` | 0.2.130 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/shared |
| `web-sys` | 0.3.107 | MIT OR Apache-2.0 | https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/web-sys |
| `windows-link` | 0.2.1 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `windows-sys` | 0.61.2 | MIT OR Apache-2.0 | https://github.com/microsoft/windows-rs |
| `winnow` | 0.7.15 | MIT | https://github.com/winnow-rs/winnow |
| `zlib-rs` | 0.6.9 | Zlib | https://github.com/trifectatechfoundation/zlib-rs |

## Rust dependencies (templates/host/Cargo.lock)

| crate | version | licence | source |
|---|---|---|---|
| `bare-metal` | 0.2.5 | MIT OR Apache-2.0 | https://github.com/japaric/bare-metal |
| `bitfield` | 0.13.2 | MIT OR Apache-2.0 | https://github.com/dzamlo/rust-bitfield |
| `cortex-m` | 0.7.10 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cortex-m-macros` | 0.7.8 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cortex-m-rt` | 0.7.7 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cortex-m-rt-macros` | 0.7.7 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `critical-section` | 1.2.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/critical-section |
| `embedded-hal` | 0.2.7 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `embedded-hal` | 1.0.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `embedded-io` | 0.6.1 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `nb` | 0.1.3 | MIT OR Apache-2.0 | https://github.com/rust-embedded/nb |
| `nb` | 1.1.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/nb |
| `proc-macro2` | 1.0.107 | MIT OR Apache-2.0 | https://github.com/dtolnay/proc-macro2 |
| `quote` | 1.0.47 | MIT OR Apache-2.0 | https://github.com/dtolnay/quote |
| `rustc_version` | 0.2.3 | MIT/Apache-2.0 | https://github.com/Kimundi/rustc-version-rs |
| `semver` | 0.9.0 | MIT/Apache-2.0 | https://github.com/steveklabnik/semver |
| `semver-parser` | 0.7.0 | MIT/Apache-2.0 | https://github.com/steveklabnik/semver-parser |
| `syn` | 2.0.119 | MIT OR Apache-2.0 | https://github.com/dtolnay/syn |
| `syn` | 3.0.10 | MIT OR Apache-2.0 | https://github.com/dtolnay/syn |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | https://github.com/dtolnay/unicode-ident |
| `vcell` | 0.1.3 | MIT OR Apache-2.0 | https://github.com/japaric/vcell |
| `void` | 1.0.2 | MIT | https://github.com/reem/rust-void.git |
| `volatile-register` | 0.2.2 | MIT OR Apache-2.0 | https://github.com/rust-embedded/volatile-register |

## Rust dependencies (templates/panel/Cargo.lock)

| crate | version | licence | source |
|---|---|---|---|
| `bare-metal` | 0.2.5 | MIT OR Apache-2.0 | https://github.com/japaric/bare-metal |
| `bitfield` | 0.13.2 | MIT OR Apache-2.0 | https://github.com/dzamlo/rust-bitfield |
| `cortex-m` | 0.7.10 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cortex-m-macros` | 0.7.8 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cortex-m-rt` | 0.7.7 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `cortex-m-rt-macros` | 0.7.7 | MIT OR Apache-2.0 | https://github.com/rust-embedded/cortex-m |
| `critical-section` | 1.2.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/critical-section |
| `embedded-hal` | 0.2.7 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `embedded-hal` | 1.0.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `embedded-hal-nb` | 1.0.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `embedded-io` | 0.6.1 | MIT OR Apache-2.0 | https://github.com/rust-embedded/embedded-hal |
| `nb` | 0.1.3 | MIT OR Apache-2.0 | https://github.com/rust-embedded/nb |
| `nb` | 1.1.0 | MIT OR Apache-2.0 | https://github.com/rust-embedded/nb |
| `proc-macro2` | 1.0.113 | MIT OR Apache-2.0 | https://github.com/dtolnay/proc-macro2 |
| `quote` | 1.0.47 | MIT OR Apache-2.0 | https://github.com/dtolnay/quote |
| `rustc_version` | 0.2.3 | MIT/Apache-2.0 | https://github.com/Kimundi/rustc-version-rs |
| `semver` | 0.9.0 | MIT/Apache-2.0 | https://github.com/steveklabnik/semver |
| `semver-parser` | 0.7.0 | MIT/Apache-2.0 | https://github.com/steveklabnik/semver-parser |
| `syn` | 2.0.119 | MIT OR Apache-2.0 | https://github.com/dtolnay/syn |
| `syn` | 3.0.11 | MIT OR Apache-2.0 | https://github.com/dtolnay/syn |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | https://github.com/dtolnay/unicode-ident |
| `vcell` | 0.1.3 | MIT OR Apache-2.0 | https://github.com/japaric/vcell |
| `void` | 1.0.2 | MIT | https://github.com/reem/rust-void.git |
| `volatile-register` | 0.2.2 | MIT OR Apache-2.0 | https://github.com/rust-embedded/volatile-register |
