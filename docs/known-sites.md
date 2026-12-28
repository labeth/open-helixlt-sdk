# The known-sites file

This public version of `hxupdate` does not write to a real unit (crates/hxupdate/README.md). One built with
writing switched on does so only after the same package has passed runs in the firmware
simulator (crates/hxupdate README, "gate"). The simulator does not model everything: the contents
of the host MCU's boot ROM are missing, and its identity-device model refuses some probes. A run
that touches these parts proves nothing, unless it is known that the result does not depend on
them. Which accesses are harmless is a fact about one firmware image. This repository holds no
such facts. You give them in a file:

    hxupdate attest-timing … --known-sites FILE
    hxupdate attest-sweep … --known-sites FILE
    hxupdate attest-field-update … --known-sites FILE
    hxupdate update --device … --known-sites FILE

and as `known-sites = FILE` in the configuration of `sweep-run`. Without the file nothing is
recorded and a write to a unit is refused. Each recorded run names the SHA-256 of the file it was
judged with, and the gate counts it only with that same file: after any change of the file, also
of a comment, the runs have to be recorded again.

An entry is a claim that you make, and a wrong one can let a package through that damages a unit.
Enter a site only when you have read the code at that address and can say why the result is the
same for every value the read could give.

## Format

Plain text. The first line is `known-sites 1`. Then one entry per line; empty lines and lines that
start with `#` are skipped. An entry is a word for its kind and all fields of the kind, as
`KEY=VALUE`, in the order below and separated by one space. Hexadecimal digits are lower case. The
file is refused as a whole when anything in it is unknown, missing, doubled, out of order or
outside the limits; no field takes a range or a wildcard.
crates/hxupdate/tests/data/known-sites.txt is an example with invented values; the command
bytes of its `ident` lines are those seen in runs of the maker's firmware in the simulator.

`rom`: reads of the host MCU's boot ROM by one instruction. 1 to 8 entries.

| field | what | limits |
|---|---|---|
| `master` | the core that reads | `M4` or `M0` |
| `pc` | address of the instruction | `0x` and 8 digits, not 0 |
| `addr` | the address it reads, as the core sees it | `0x` and 8 digits |
| `phys` | the same, on the bus | in the boot ROM, 0x10400000 to 0x1040ffff |
| `max` | the most reads in a run | 1 to 64 |
| `before` | every read is earlier than this, in seconds from power-on | above 0, at most 10 |
| `why` | why the result does not depend on the value: the rest of the line | not empty |

`ident`: equal transactions with the identity device. 1 to 8 entries.

| field | what | limits |
|---|---|---|
| `cmd` | the command byte | a read command: `0xbd`, `0xb5`, `0xb9`, `0xbe` |
| `addr` | the address byte, or `-` for none | `0x` and 2 digits |
| `len` | bytes read | 0 when refused, 1 to 8 when `ok` |
| `outcome` | what the simulator reports | `ok`, `cmd_refused` (then `addr=-`), `addr_refused` (then with an address) |
| `count` | exactly this many in a run; `-` for any number, only with `ok` | 1 to 16 |
| `before` | as above; `-` for any time, only with `ok` | above 0, at most 10 |
| `why` | as above | not empty |

`host` (at most 4) and `package` (at most 4): images of the unit's own firmware, with `sha256` (64
digits) and `name` (one word). `host` is the SHA-256 of the image in record 0/1, for the way back
to that firmware; `package` is the SHA-256 of the archive of a complete package, the only accepted
baseline of a package without all records. For now a `package` entry is also what allows a write to a
unit at all. It claims that the archive is the maker's own and unchanged. A wrong entry can damage
the unit; a package that holds our own programs is refused all the same. A file may name none; then
none of this is possible.
