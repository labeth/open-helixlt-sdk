# Not known on a real unit

What our programs and tools assume about the unit and nobody has confirmed on one. The order is that of the
harm: first what can hurt ears or parts, then what can leave the unit without a firmware, then what only
sounds wrong or does not work. A line goes away when a measurement has settled it; the result and how it was
found then stand in the specification.

**How it can be found out**, the least risky way first:

- **watch**: the unit runs the maker's firmware, unchanged. Nothing is written to it and nothing of ours
  runs. A meter or an oscilloscope looks at a pin, or a person looks at the screen and the jacks.
- **read**: as before, and the computer asks over USB or a debug port, reading only. A debug port must be set
  not to stop or reset the chip.
- **write**: something is written to the unit, or something of ours runs. Only after every line of the
  first two parts that says "watch" or "read" is settled, and after the owner has said yes.

**A unit that is opened for this is off and unplugged, from the mains and from every cable, while probes and
clips are set, moved or taken away.** Only then is it plugged in and switched on. The mains side, with its
cover, stays closed: nothing on this page is measured there.

**Where the oscilloscope's ground goes.** The clip of an ordinary oscilloscope is tied to the earth of the
mains, so it makes a short with every point that is not at earth. It goes to the signal ground of the board
and nowhere else: the shell of the USB socket, or a ground pad that a meter showed to be connected to it with
the unit unplugged. Before the clip is set for the first time, plug the unit in without it and measure the
voltage, alternating and direct, between that point and the clip: it has to be near zero. If it is not, or
if no such pad is near the pin, do not connect the clip; use a differential probe or leave H1 to H6 out.

Before anything is measured: no headphones on, amplifiers and speakers off or unplugged, the volume down.
Measure at the connector of a chip or at a part beside it, with a probe of high impedance, never on the
supply side. A slip of the probe can short two pins: that is a risk also with "watch".

Some lines watch the maker's own update program at work. That is a write, but the maker's: it is done only
when the owner updates the unit anyway.

Sources: "spec" is the numbered specification in open-helixlt. What it calls UNVERIFIED nobody has confirmed
on a unit.

## 1. Ears and hardware

| No. | What we assume | Where it comes from | If it is wrong | How to find out |
|---|---|---|---|---|
| H1 | The converters change data on one edge of the bit clock and the DSP reads on the other (falling edge; frame sync active high) | no source names the edge or the polarity; ours are the reset values of the DSP's port | each sample is read or sent one bit off: noise up to full level at every output | **watch**: bit clock (DAI P17), frame sync (P16) and output data (P18) of DSP 2 on an oscilloscope with a quiet input: on which edge the data change, and the level of the frame sync at the first bit |
| H2 | The first data bit comes with the frame sync, or one bit after it | assumption (open-helixlt-firmware docs/dsp-io.md) | the sign bit is lost or doubled: full-level noise with a loud signal | **watch**: the same picture as H1 with a known tone; count the bit clocks between frame sync and sign bit |
| H3 | The board drives DAI P01, P04, P07, P09 to P11, P16 and P17 of both DSPs; whoever owns the clocks, it is not a DSP | spec 05 §1.1, UNVERIFIED | two outputs work against each other and can be damaged | **watch**: the eight clocks have to run while the DSPs are held in reset; the unit does that for a short time at each start |
| H4 | DAI P05, P08, P13, P19 and P20 are free for our use, and DAI P06 is an input of DSP 1 for the USB sound | P05, P08, P13, P19, P20: "no known use" in spec 05 §1.1. P06 contradicts the same table, which has it as an S/PDIF output | our output works against another one; or the USB and converter data are not there | **watch**: level and activity of each of these pins at both DSPs, during the start and while the unit plays and records over USB |
| H5 | FLAG2 and FLAG3 are outputs of the DSP; one of them is the ready line. What else sits on them is not known | seen in the simulator with the maker's firmware: both high at the start, FLAG3 low when ready, FLAG2 stays high (spec 03 §2) | as H3, or a part that hangs on FLAG2 gets the wrong level | **watch**: both pins of both DSPs from power-on until the unit plays, and which of them reaches the host's PE_0 and P6_1 |
| H6 | P1_4 of the host (GPIO0[11], "OUT7") may be driven high from the very start, before a DSP runs | spec 02 §8.7: output, high in normal operation, purpose UNVERIFIED. When it goes high is not in the source. For an input until the DSPs run: spec 10 §4 asks that of every other pin of unknown role, and an input leaves the level to the board. Against it: only that the maker's firmware has it high later | it may be a mute, a reset or the supply of the converters: the outputs would be open while no DSP controls them | **watch**: the time at which the pin goes high, beside the first bit clock and the reset of the DSPs (PE_1, PD_16), and what happens at the outputs then |
| H7 | The outputs are not muted by the board, and the converters need no set-up | spec 05 §1 leaves both open: no control bus to a converter is known | a loud click at start or stop, or a converter in another format than H1 says | **watch**: markings of the converter parts and their data sheets; the level of their mode pins; the outputs with a scope while the unit is switched on and off |
| H8 | The outputs are coupled for alternating voltage: a constant value in our data does not reach the jack | not in any source | a steady voltage at the jack heats a speaker or a headphone | **watch**: the direct voltage at each output jack in rest; a part of the board between converter and jack tells the rest. Our own test with a constant value comes last (**write**) |
| H9 | PA_3 and P8_1 high close the contacts of the EXT AMP jack, and low opens them | spec 10 §4, UNVERIFIED | the contact is closed with a pedal in the same jack, or an amplifier is switched when nobody asked | **watch**: resistance from tip and ring to ground at the jack, with the setting on and off, beside the two pins |
| H10 | The other pins that our host and panel programs drive are outputs of that chip on this board | spec 02 §8, 03 §2, 06 §1.2, 07 §1.4; the specifications do not say where that is known from. docs/driven-pins.txt names each | as H3 | **watch**: each pin of docs/driven-pins.txt without a recorded source: it has to follow what the maker's firmware does with it (a key, a picture, a light, a MIDI message) |
| H11 | CLKIN of the DSPs is 25 MHz | circular: the maker's clock setting (x 18, / 2) gives the highest allowed 450 MHz only with 25 MHz (spec 03 §1) | with a faster clock the DSP runs beyond its limit; with a slower one every time in our programs is wrong | **watch**: frequency at the oscillator beside the DSPs, or its marking |
| H12 | DDR2: 32 MiB or more, 8 banks, 512 columns, the timing of our placeholder at 225 MHz | assumption; no source names the part | wrong data in echoes and loops, which can be loud; a wrong drive strength does no lasting harm | **watch**: marking of the memory parts beside each DSP, then the data sheet |
| H13 | The power for the display is on with P6_7 low, and the display takes our order of signals | spec 07 §1.4 | a display that gets signals without power, or the other way round, can be harmed over time | **watch**: P6_7 beside the display's supply at the start and at the end |

## 2. The way back, before any write

| No. | What we assume | Where it comes from | If it is wrong | How to find out |
|---|---|---|---|---|
| W1 | The loader starts from host copy 0 or 1, takes the other when one is damaged, and checks the checksum | not known (spec 02 §4.2: "the main open safety question") | with one damaged host copy the unit does not start and has no update mode: no way back by USB | **read**: a copy of the loader from its flash over a debug port, if the port is open; it answers this, W2 and part of W12. A trial with a damaged copy is a **write** and comes last |
| W2 | No update touches the loader, which lies in a flash of its own | spec 02 §4.2, UNVERIFIED | a failed update would be final | **watch**: a flash part at the SPIFI pins; its write-protect and chip-select lines during an update that the maker's own program makes |
| W3 | The unit starts normally after a write without the end command (command 10) with the power switched off and on. (After a session without an update one unit did: crates/hxupdate/PROTOCOL.md §2b) | the end command is left out because it damaged host copy 0 in the simulator in update mode; the start checks the partitions, not the command (spec 08 §7.6, read, not seen) | after our update, though each record is right, the unit asks for an update again | only with a **write**: the maker's own version over itself |
| W4 | Footswitches 6 and 12 at power-on lead to update mode also after a damaged update | spec 08 §7.1 and 10 §3.4. That they do so on a sound unit can be seen at once | the printed way back does not begin | sound unit: **read**, start it so and look for the USB serial number `1`. Damaged unit: **write**, last |
| W5 | The maker's firmware reaches update mode when the header of record 3 (panel) is zero | our reference unit assumes it (hxupdate, unit.rs); the start handles the panel first, and the footswitches may be read through it | a power cut while record 3 is written leaves no way back; a whole package always opens record 3 | **watch**: whether footswitches 6 and 12 are read by the host (PF_9, P4_0, PF_8 switch while the panel is in reset, spec 02 §8.6). The case itself: **write**, last |
| W6 | A damaged record 2 (DSP) does not keep the unit from update mode | as W5 | as W5, for the largest record, which takes the longest to write | the maker's firmware in the simulator with a damaged record 2 comes first; on a unit: **write**, last |
| W7 | Command 10 in update mode that was entered with the footswitches is harmful, or not | only the simulator: host copy 0 lost its header | none while hxupdate does not send it | not needed on a unit; **read** the traffic of the maker's own update program: whether it sends the command in this mode |
| W8 | A write longer than its partition goes on into the next one | spec 08 §7.6 | none while hxupdate refuses such a package | not needed; do not try it |
| W9 | The answer of the maker's firmware to command 4 ("valid") means the content was checked, not only the header. Our own service checks the content of the two host copies | not known | hxupdate leaves a host copy alone that has a sound header and damaged content | the maker's firmware in the simulator with one changed word in the content of a partition; on a unit only as a **write** |
| W10 | One transfer to the unit never stalls for longer than 5 s | assumption (usb.rs) | hxupdate gives up in the middle of a record; the way back is then needed | **watch**: the longest gap in the USB traffic of the maker's own update program |
| W11 | If all else fails, the host can be started through its debug port or its USB boot ROM | UM10503 ch. 5 describes both; whether the board leaves them open is not known | a unit without a sound host copy needs its flash or eMMC unsoldered | **watch**: the levels of P1_1, P1_2, P2_8 and P2_9 at the start, and whether test points for SWD are there. **read**: whether the debug port answers |
| W12 | The watchdog's flag and the backup registers outlast a watchdog reset; neither the loader nor the maker's firmware uses them | UM10503 for the chip; for the two programs not known | our count of failed starts is wrong, or it overwrites two words of the maker's firmware | **read**: the 64 backup registers over the debug port under the maker's firmware, twice with a restart between |
| W13 | A reset of the core (CORE_RST) also stops the watchdog, so that the maker's firmware does not inherit ours | `chip_reset` (lpc43xx-hal) relies on it for a reset by the watchdog too, from UM10503 §14.4 and §37.7.1; not seen on a chip | after the way back the unit is reset again and again | on a bought board with the same chip: a program that starts the watchdog and then resets. No unit is needed |
| W14 | A reset that a processor asks for itself (SYSRESETREQ) leaves the backup registers as they are; no program of ours uses this reset on the host chip | UM10503 Table 166; not seen on a chip | none today; a program that restarts this way and counts its starts there would count wrong | on the board of W13, with the same program: a word in a backup register before and after SYSRESETREQ |

## 3. Wrong sound, or something that does not work

| No. | What we assume | Where it comes from | If it is wrong | How to find out |
|---|---|---|---|---|
| S1 | DAI P18 of DSP 2 carries outputs 1 to 8, P20 outputs 9 to 16; P13 and P19 of DSP 1 carry the inputs | P18: spec 05 §1.1 ("most likely"); the others are assumptions | silence, or sound at the wrong jack | **watch**: a tone at one jack after the other, and on which pin and in which slot it appears |
| S2 | Link port 1 of DSP 1 leads to link port 0 of DSP 2 | spec 03 §7, "most likely" | no sound passes from DSP 1 to DSP 2 | **watch**: activity at the clock pins of the four ports while the unit plays |
| S3 | The volume knob is not on channel 7 of the host's converter, which we read as a pedal | spec 10 §3.1: channels 2, 5 and 7, which is which is UNVERIFIED | the knob moves an effect, and no pedal does | **watch**: the voltage at the three inputs while the pedal, the knob and a pedal at the jack are moved |
| S4 | The USB sound of the host reaches DSP 1 at DAI P05 and P06 | our own choice for the simulator, on both sides | no USB sound; see also H4 | **watch**: with H4 |
| S5 | The master clock is 24.576 MHz and the rate 48 kHz | inferred (spec 05 §1) | wrong pitch and speed | **watch**: frequency at DAI P07 and P16 |
| S6 | The DSP's SPI keeps its place in a word over the start | seen in the simulator only | the link to the host takes longer to come up; it finds its place by itself | **write**, with the first program of ours |
| S7 | Nothing: the four sends stay silent. Which of the eight slots on DAI P18 of DSP 2 leads to which jack is not known | spec 05 §2 gives DSP 2 the sends (4), the XLR outputs (2), the jacks (2), the headphones (2) and the digital outputs. Four, two and two fill the eight slots of P18; the headphones would then be on P12 or P15. That is only counting, no source says it | our sound at a send feeds a pedal or an amplifier that expects another level | **watch**: with the maker's firmware a tone to one output after the other (a send block, main volume, headphone volume), and the slot of P18, P12 and P15 of DSP 2 in which it appears |
| S8 | Nothing: S/PDIF and L6 LINK stay silent; we drive neither with a digital signal | spec 05 §1.1: both carry the same S/PDIF signal, UNVERIFIED. Two pins and two digital jacks suggest one each; no source says which. H4 has our other use of P06 | a loudspeaker on L6 LINK gets a signal with a wrong level or none | **watch**: P02 and P06 of DSP 2 while S/PDIF and L6 LINK are switched on and off in the maker's settings, and which one goes on when only one of them is on. The channel status bits (professional or consumer) with a receiver at each jack |
| S9 | Nothing: DAI P14 is not driven by us | spec 05 §1.1: the DSP gives out a clock of 1.536 MHz there; its receiver is not known | a part that needs that clock does not work, perhaps one of the outputs of S7 or S8 | **watch**: where P14 of each DSP leads, and whether the clock stops when an output is switched off |
| S10 | The DSP's ready line stays high long enough at a start for the host to see it | our own programs only; no source gives a time for the maker's | the host takes a started DSP for a dead one and starts it again | **watch**: the length of the first high time of the ready line (H5) at several starts with the maker's firmware |
| S11 | The panel's I2C bus comes free by itself after a transfer that broke off | no source says what holds the bus and how to free it | keys, knobs or touch stay dead until the unit is switched off | **watch**: SDA and SCL of the panel at a start and while keys and knobs are used. Then, with our firmware in a unit that may be risked, a reset of the panel in the middle of a transfer |
| S12 | Every chip that the host waits for at the start answers | some waits of the start have no end; what a real unit does when a chip stays silent is not known | a unit with one broken part shows nothing at all, not even update mode | **read**: which waits of the start have no end (list in our code). **watch**: how long each chip takes to answer at a cold and at a warm start |
| S13 | The write cache of a newer memory card is off after power-on | from memory only; the public text of the standard that we have (JESD84-A43) does not know a cache | a block that the card called written is lost when the power goes, also the header of a host copy | **read**: the card's EXT_CSD register, bytes CACHE_SIZE and CACHE_CTRL, over the maker's firmware's own start (watch the lines) or in a card reader when the part is replaced |

## The first visit with a meter

All lines with "watch", in this order, need one opened unit with the maker's firmware and nothing else:
1. markings of the parts, with the unit unplugged (H7, H11, H12, W2, W11);
2. with a meter: direct voltage at the jacks (H8), the contacts of the EXT AMP jack (H9);
3. the check of the oscilloscope's ground, as above. If it fails, the visit ends here;
4. one long record of the start at H3, H5, H6 and H13;
5. the picture of H1 and H2. It comes before step 4 only if a ground pad beside the converters passed step 3;
6. the pins of H4, H10, S1 to S5 and S7 to S11.

No program of ours is needed for any of it.
