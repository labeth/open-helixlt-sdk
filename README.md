# open-helixlt-sdk

> **WARNING: NOT TESTED ON REAL HARDWARE.**
> The firmware has been tested in a simulator only; the update tool is not proven on real units.
> Our records name no firmware or sound of this project that was loaded onto a real unit, and
> nothing here counts as tested on one. For one command to a real unit they do not say which
> program sent it. This version does not write to a real unit. One built with that switched on can
> make the unit unusable for good, may damage it or what is connected to it, and there may be no way back to the
> original firmware. Do not use it on a unit you cannot afford to lose. No warranty; you use it at
> your own risk. An independent project, not made or supported by the maker of the unit.

> **WARNING.** Do not load a program built from this repository onto a unit, by no way. The host, panel
> and DSP programs drive pins for which it is not recorded how it is known that they are outputs on this
> board. Two outputs that work against each other can damage the unit, and simulator tests do not rule
> that out. The pins are listed in [docs/driven-pins.txt](docs/driven-pins.txt).
>
> This is an independent, unofficial project for the Line 6 Helix LT. It is not affiliated with,
> endorsed by or approved by Line 6 or Yamaha Guitar Group. Line 6 and Helix are trademarks of their
> owners and are used here only to say which unit this is for. Everything here is delivered as is,
> without any warranty; see the LICENSE file. None of this firmware has ever run on a real unit. It may
> damage a unit, and sound can suddenly be very loud.

Everything needed to write, build, package, load and debug your own firmware for the Helix LT:
register-access crates and drivers for its chips, a board support package, runtimes, firmware
templates, the update-package builder and the USB update/recovery tool. Built and tested against
the simulator `open-helixlt-sim` and the SHARC toolchain `open-sharc-toolchain`.
See `docs/architecture.md`. The tests on GitHub are new and have not had a complete green run yet.
An earlier history of this repository exists and is kept private.

Before the first build run `scripts/registers.sh`, once: it makes the register-access code from the chip maker's files, which
it fetches from the network and checks. The build also needs `open-sharc-toolchain`, `open-sharc-sim` and `open-helixlt-sim` beside this
folder. Then `cargo xtask build` builds the templates, `cargo xtask run` runs them in the simulator, and `cargo test --workspace` runs the
tests. [Getting started](https://github.com/labeth/open-helixlt/blob/main/docs/getting-started.md) names the tools.

To give the command line tools to others, build them with `cargo xtask tools`: a plain `cargo build`
leaves the directories of your computer in them, and with those often your name.

License: GPL-3.0-or-later (`LICENSE`), as every repository of the project, for all packages and
files, the templates included; there are no exceptions. Firmware that links these crates or starts
from a template is therefore under the GPL as well when it is passed on. The register definitions
in `crates/lpc43xx-pac` and `crates/lpc40xx-pac` are generated from the chip maker's SVD files,
which are not in this repository; the README of each names its source and terms.
