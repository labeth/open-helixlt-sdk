# Publication blockers

Content that must be resolved before anything that contains it is pushed to a public repository.
Fed by the provenance and licence watch; an entry is closed only by the owner's
ruling, with its date.

Standing checks before every push: the provenance scan is clean (vendor names,
strings, source-file names, code/data addresses, uncited hex constants and tables reviewed), every
dependency's licence is allowed (`deny.toml`), and `docs/third-party.md` lists every import.

## Before anything is installed

**Do not load a program built from this repository onto a unit.** `docs/driven-pins.txt` lists every pin that our
programs drive, with the source of the knowledge that it is an output on this board. For all but the DSPs' two
flag pins it is `not recorded`, and those two were seen in the simulator only. Two outputs that work against each other
can damage the unit. A fault of this kind was there: the DSP template sent audio to DAI pin 4, which the board drives
(spec 05 §1.1). The simulator now fails a run that drives a pin outside the list (REQ-SDK-306); it does not replace the
sources. This holds until each pin has one. In this version `hxupdate` writes nothing to a unit; a version built with
writing switched on writes only the maker's own, unchanged packages (REQ-SDK-517). There is no bring-up probe for a unit
(REQ-SDK-305). These stops go by a change of the source, never by an option.

The repository is published with this warning. The owner allows public repositories that are clear about the risk to the
hardware and about what is not tested. An AI agent applied that to this point on 28 December 2026.

## Open

None.

## Closed

- **Publication.** The owner's answer (28 December 2026, in conversation; an AI agent wrote it down): this repository
  becomes public. What was reviewed before that stands in the project's
  [contributing](https://github.com/labeth/open-helixlt/blob/main/docs/contributing.md#provenance); no person has gone
  through the whole tree.
- **Origins.** Some facts here were learnt from the maker's own firmware, update package or editor. The owner's
  answer (28 December 2026, in conversation; an AI agent wrote it down): the facts may be public where they say
  where they came from; where that is not known any more, the text says so. Before December 2026 some places here
  named no origin; they were corrected as far as the origins are known, and an earlier private history of this
  repository exists.
  - Update protocol (`crates/hxupdate`): `PROTOCOL.md` says how it was learnt. Values that the client took from
    the maker's editor are marked in `src/proto.rs`.
- **Name.** The owner's answer (28 December 2026, in conversation; an AI agent wrote it down): the commits and the
  copyright notices carry the name "labeth".
- **Real units.** The owner's answer (28 December 2026, in conversation; an AI agent wrote it down): none of our own
  firmware has ever run on a real unit.
