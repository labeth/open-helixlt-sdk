// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Recovery instructions, printed by `hxupdate recovery` and before every write.

/// The warning at the top of the repository's README; shown in full before every device write,
/// ahead of the question for the confirmation ([`crate::gate::confirm`]).
pub const WARNING: &str = "\
WARNING: NOT TESTED ON REAL HARDWARE.
The firmware has been tested in a simulator only; the update tool is not proven on real units.
Our records name no firmware or sound of this project that was loaded onto a real unit, and
nothing here counts as tested on one. For one command to a real unit they do not say which
program sent it. This version does not write to a real unit. One built with that switched on can
make the unit unusable for good, may damage it or what is connected to it, and there may be no way back to the
original firmware. Do not use it on a unit you cannot afford to lose. No warranty; you use it at
your own risk. An independent project, not made or supported by the maker of the unit.";

/// Printed ahead of the recovery text while [`crate::usb::WRITES_TO_A_UNIT`] is off.
pub const WITHOUT_WRITES: &str = "\
This public version does not write to a real unit, so it refuses the commands below that begin with
`hxupdate update --device`. To put the maker's firmware back, use the maker's own update program. The
steps are for a version that was built with writing switched on.";

/// Shown before a device write, after [`WARNING`].
pub const BEFORE_WRITE: &str = "\
Before writing:
  * Be sure that the package is for this model. The unit does not check it (spec 11), and this tool
    compares only a word of the package's head whose meaning is not confirmed.
  * Back up presets, setlists, IRs and global settings with the editor.
  * Power the unit from its own supply; use a short cable straight into the computer,
    no hub; disable sleep on the computer.
  * Do not unplug or switch off while the update runs.
  * If anything goes wrong, see `hxupdate recovery`.";

/// Why only the maker's packages go onto a unit for now, and how to get the maker's firmware back;
/// part of the refusal ([`crate::gate::check`]).
pub const ONLY_THE_MAKERS: &str = "\
For now only the maker's own, unchanged packages are written to a unit: firmware of this project may \
drive pins that the board drives too, which can damage the unit, and passing simulator tests does \
not rule that out. No option passes over this (docs/first-trials.md of open-helixlt-firmware). The \
maker's package is still accepted: name its SHA-256 as `package` in the known-sites file. That entry \
claims that the archive is the maker's own; a wrong one can damage the unit. The maker's own update \
program puts the maker's firmware back too.";

/// The way back after anything that went wrong, part of every message about it. No end command: in
/// update mode cmd 10 works on storage the unit has not set up in that mode, and in the simulator it
/// damaged the first partition's header (PROTOCOL.md §2a).
pub const RECOVER: &str = "\
To recover: switch the unit off, hold footswitches 6 and 12 while switching it on (update mode), \
install the whole package with the command that `hxupdate update` showed before the write, and \
switch the unit off and on after the tool reports success. If the footswitches are ignored once, \
switch off and hold them again.";

/// Shown after an update: an inspect is no check of it, and leaves a message that looks like one.
pub const NO_INSPECT_AFTER: &str = "\
Do not run `hxupdate inspect` to check this update. After an inspect a unit can show \"Update failed,
please reboot and try again\": that is about the inspect's own session, which wrote nothing, and
says nothing about the update before it. Power-cycle the unit if you see it.";

/// What `inspect` cannot see; also why it never ends as if all were well on a device.
pub const INSPECT_PROVES_LITTLE: &str = "\
This shows only that the update service answers. In update mode, after an update that failed, the \
unit gives the same answers, and it does not say whether its partitions are valid, which firmware \
runs or which version its panel has. What tells is the unit itself: its normal screen, and that it \
plays.";

/// What to do about one damaged host copy; part of the refusal to write anything beside it.
pub const DAMAGED_HOST_COPY: &str = "\
A damaged host copy is written only when the owner decides it: add --owner-decides-host-install to \
the command, with the whole package of the version that the other copy has. The tool then writes \
the damaged copy alone and leaves the good one as it is (it needs the recorded field evidence of \
that host image, crates/hxupdate README). The other way is the maker's own update program";

/// Shown after a device write that ended without the end command.
pub const AFTER_NO_RESET: &str = "\
Every record is written and verified by the unit, and this tool has ended the session. No end command
was sent, so the unit does not restart by itself; it may show that the update failed, which is
expected here. It is safe to switch it off now that this text is shown, not before. Wait one more
minute all the same, as nobody has confirmed on a unit that it writes nothing after the last answer.
Then switch it off and on, without holding a footswitch, and keep the power on until the normal
screen is back. Only that screen shows that the update worked; `hxupdate inspect` cannot.";

/// Shown when the end command could not be sent whole.
pub const AFTER_END_NOT_SENT: &str = "\
The end command may have reached the unit all the same. If the unit restarts by itself, keep the
power on until the normal screen is back, which takes several minutes. If nothing changes on its
screen, switch it off and on, without holding a footswitch, and keep the power on until the normal
screen is back.";

/// Shown when the end command was asked for and the unit may be in update mode.
pub const UPDATE_MODE_NOTE: &str = "\
note: the unit's USB serial number is `1`: it was started in update mode by footswitches 6 and 12.
The end command is not sent in this mode, whatever options are given.";

/// The same for a unit that runs an image of this project: it serves by itself, so neither the serial
/// number nor a footswitch says anything.
pub const OWN_SERVICE_NOTE: &str = "\
note: the unit runs an image of this project. The end command is not sent to it, whatever options are
given.";

/// Shown after a device write whose end command went out.
pub const AFTER_WRITE: &str = "\
Keep the power on until the normal screen is back. Do not unplug the unit or switch it off: it
still writes its memory, resets and rebuilds its presets, which takes several minutes. Only the
normal screen shows that the update worked; `hxupdate inspect` cannot.
If the normal screen does not come back: switch the unit off, hold footswitches 6 and 12 while
switching it on (update mode), install the whole package with the command that this tool showed
before the write, and switch the unit off and on after the tool reports success.";

/// Shown after the rescue image was written to record 0 by the vendor firmware.
pub const AFTER_RESCUE_INSTALL: &str = "\
The rescue image is in record 0. Do not judge it yet: the first start after the install may still be
the vendor firmware. When the unit has restarted and its display has settled, power-cycle it.
From then on every power-on offers the rescue image's USB service for 60 s; without a client the
unit then starts the vendor firmware. To look at it, start this first and then switch the unit on:
    hxupdate inspect --device --i-understand-the-risks --wait-for-rescue 120 --build-of PACKAGE
PACKAGE is the one just installed: the tool then says whether the unit runs its build.
To remove it, write the whole vendor package the same way (`hxupdate recovery`, item 8).
If the unit shows nothing after the power cycle, and neither the rescue image nor the vendor
firmware appears on USB, the start-up loader accepts neither copy: see `hxupdate recovery`, item 3.";

/// Shown after vendor records were written to a unit that runs the rescue image.
pub const AFTER_WAY_BACK: &str = "\
Keep the power on until the unit has restarted. Then switch it off and on, whatever its display
shows: only that start tells what is installed.";

/// Part of every message about a write through the rescue image that did not end well. The rescue
/// image runs from memory: as long as the unit is on it takes another update, whatever is on the
/// card, and with record 0 open or not valid it does not restart by itself.
pub const RESCUE_STAY_ON: &str = "\
Keep the unit switched on: the rescue image still runs and takes another update, whatever was \
written so far. Wait 5 s and run the same command again. Only if the unit is no longer on USB, \
switch it off and on and run the command again.";

/// Why the rescue image refuses record 0 when it can read neither host copy, and what does not help: the
/// unlock ends with the connection it was sent on.
pub const NEITHER_READABLE: &str = "\
neither host copy can be read. Then the image allows record 0 only after an unlock on the connection of \
the update. `hxupdate update` with the maker's whole package asks for it and does both. Do not unlock \
with another program and then start this one: a new connection ends the unlock. Keep the unit switched \
on, as its next start may find no copy to run";

/// What the user types for an unlock ([`UNLOCK_QUESTION`]).
pub const UNLOCK_PHRASE: &str = "UNLOCK RECORD 0";

/// Asked before the rescue image is told to write record 0 although it can read neither host copy.
pub const UNLOCK_QUESTION: &str = "\
Neither copy of the host firmware on the unit can be read, so nobody knows whether one of them is
still good. Nothing was written. Keep the unit switched on.
First try the same command again without an unlock: a read error may pass.
An unlock lets the rescue image write the maker's host firmware all the same. THE RISK: a copy that is
good and only cannot be read now is overwritten. If the write then fails or the power goes before it is
complete, the unit may have no copy left that it can start from, and only hardware access helps then
(`hxupdate recovery`, item 3).
The unlock is for this one update, on this connection, with the maker's whole package.";

/// Shown before a write through the rescue image, ahead of the command.
pub const RESCUE_WAY: &str = "\
If anything goes wrong, keep the unit switched on, wait 5 s and use the command below. If the unit is
no longer on USB, start the command first and then switch the unit off and on. If the rescue image
does not appear any more, start the unit in update mode (footswitches 6 and 12) and use the command
without --wait-for-rescue:";

/// Shown when the unit is not shown to run the build that the user named.
pub const OTHER_BUILD: &str = "\
Do not go on with tests of that package. The way back does not depend on this: the maker's whole
package is written to a unit with any build of the rescue image (`hxupdate recovery`, item 8).";

/// The unit answered the service selection with a refusal.
pub const SERVICE_REFUSED: &str = "\
the unit refused the update service: it serves one update session at a time. The rescue image frees \
it 4 s after the last traffic of the other session. Keep the unit switched on, see that no other \
hxupdate runs, wait 5 s and run the same command again";

/// Shown after an inspect of the rescue image.
pub const AFTER_RESCUE_INSPECT: &str = "note: the rescue image waits up to 10 minutes for another \
session and then starts the vendor firmware. Power-cycle the unit to start over.";

/// The files and options of a recovery ([`command`]).
#[derive(Clone, Debug)]
pub struct Way {
    pub log: String,
    pub known_sites: String,
    /// The complete package that the unit ran before.
    pub baseline: String,
    /// The whole package to install.
    pub package: String,
    /// Options of the first command that the gate needs again.
    pub options: Vec<String>,
    /// The seconds to wait for the rescue image, if it does the writing (`--wait-for-rescue`). Only it ends that
    /// wait: a unit in the maker's update mode never does.
    pub wait: Option<u64>,
}

/// How long a recovery through the rescue image waits for it, in seconds.
pub const RESCUE_WAIT_S: u64 = 120;

/// The owner's decision about records 0/1, which a write through the rescue image needs.
const OWNER: &str = "--owner-decides-host-install";

impl Way {
    /// The command with words in place of the files, for the general text.
    // TRLC-LINKS: REQ-SDK-522
    pub fn in_words() -> Self {
        Self {
            log: "LOG".into(),
            known_sites: "SITES".into(),
            baseline: "BASELINE".into(),
            package: "PACKAGE".into(),
            options: Vec::new(),
            wait: None,
        }
    }

    /// The same package for a unit in the maker's update mode.
    // TRLC-LINKS: REQ-SDK-056, REQ-SDK-522
    pub fn in_update_mode(&self) -> Self {
        Self {
            wait: None,
            ..self.clone()
        }
    }

    /// The same package for a unit that runs the rescue image, which says itself what it holds.
    // TRLC-LINKS: REQ-SDK-056, REQ-SDK-522, REQ-SDK-525
    pub fn through_the_rescue_image(&self) -> Self {
        let mut way = self.clone();
        way.baseline.clone_from(&way.package);
        if !way.options.iter().any(|o| o == OWNER) {
            way.options.push(OWNER.into());
        }
        way.wait = way.wait.or(Some(RESCUE_WAIT_S));
        way
    }
}

/// `word` as a shell reads it back.
// TRLC-LINKS: REQ-SDK-522
fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        return word.into();
    }
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// The command that installs the whole package on a unit in update mode, or through the rescue image
/// ([`Way::wait`]), for a shell.
// TRLC-LINKS: REQ-SDK-056, REQ-SDK-522
pub fn command(way: &Way) -> String {
    let files = [
        ("--log", &way.log),
        ("--known-sites", &way.known_sites),
        ("--baseline", &way.baseline),
    ];
    let mut s = "hxupdate update --device --i-understand-the-risks --no-reset".to_string();
    for (option, file) in files {
        s.push_str(&format!(" \\\n           {option} {}", quoted(file)));
    }
    let wait = way.wait.map(|s| format!("--wait-for-rescue {s}"));
    let last = way.options.iter().chain([&way.package]).map(|w| quoted(w));
    let last: Vec<String> = wait.into_iter().chain(last).collect();
    s.push_str(&format!(" \\\n           {}", last.join(" ")));
    s
}

/// The full recovery text, with the command for `way`.
// TRLC-LINKS: REQ-SDK-056, REQ-SDK-522
pub fn text(way: &Way) -> String {
    let through = way.through_the_rescue_image();
    let commands = [command(&way.in_update_mode()), command(&through)];
    let mut parts = RECOVERY.split("COMMAND");
    let mut s = parts.next().unwrap_or_default().to_string();
    for (command, more) in commands.iter().zip(parts) {
        s.push_str(command);
        s.push_str(more);
    }
    s
}

/// The recovery text; [`text`] puts the commands in the places of `COMMAND`: for a unit in the maker's update
/// mode, then for one with the rescue image.
const RECOVERY: &str = "\
Recovery

These steps come from the specifications and from runs in the simulator. Seen on a real
unit, and on one only, were the update mode by footswitches (1), with the maker's own update program,
and the start after a session without an update (6).

1. Update mode by footswitches. Switch the unit off. Hold footswitches 6 and 12 and switch it
   on; keep holding until the screen shows that the unit is in update mode. It now accepts an
   update over USB even if the other partitions are damaged. Install the whole package again,
   not only the records that look damaged:
       COMMAND
   LOG is a file for the messages. SITES is the known-sites file that names the package
   (docs/known-sites.md). BASELINE is the complete package that the unit ran before; if an update
   from one version to another was cut off, it is the older one. PACKAGE is the package to install.
   Before a write this tool shows the command with your own files in it: keep it. It starts no write
   whose way back it would refuse.
   After it reports success, switch the unit off and on. The tool sends no end command in this mode:
   that command is meant for normal operation, and in update mode it damaged the first partition in
   the simulator. If the footswitches are ignored once, switch off and hold them again.
   (footswitch numbering: spec 06; the mode is part of the unit's host firmware, so it needs
   one working host copy and a working panel controller).

2. Update mode after a failed start. If an update was interrupted, the unit usually starts in
   update mode by itself (the screen reports a boot failure and update mode). That is
   expected, but do not wait for it (the unit can also stop at its start screen): switch off
   and recover as in 1. A partition that was being written when power failed has a zeroed header and
   is rewritten from the start. What a power cycle does after an update that was broken off while it
   wrote was never tried on a unit.

3. Interrupted while writing a host copy (records 0 and 1). By spec 08 the unit should keep one
   valid copy: it refuses to write a host copy while the other one is invalid, and this tool
   writes them one after the other, each verified by the unit before the next starts. If the tool
   refuses because one host copy is damaged, the command of 1 needs --owner-decides-host-install
   (add it if it is not there): it then writes the damaged copy alone, beside a good one of the same
   version. If the unit shows
   nothing at all after power-on, the start-up loader did not find a host copy it accepts; how
   it chooses is not known. Do not keep power-cycling. Recovery then needs hardware access
   (the processor's debug port, or its USB boot ROM selected by strap); see the board
   documentation in the open-helixlt specs before attempting it.

4. Panel controller loop. If, after a package that changed record 3, the unit never reaches
   its normal screen or update mode, the host may be reprogramming the panel at every start
   because the versions differ (spec 06 §2). Footswitch recovery cannot help (it is read after the
   panel check). This tool refuses such packages unless forced; if it happens, hardware
   recovery as in 3 is needed.

5. Never write a package that has not passed `hxupdate update --simulator --sweep`: the tool
   refuses device writes without such a run.

6. \"Update failed, please reboot\" after a session without an update. In update mode the
   unit treats a session that ends without writing (an inspect, or an update this tool
   refused after starting it) as a failed update. Nothing was written, and one unit started
   normally after a power cycle without held footswitches. That holds for a session that wrote nothing:
   after an update that was broken off while it wrote, it was never tried on a unit (see 2). In normal operation the unit keeps
   the update-service session open until it is powered off, so
   power-cycle it before the next session.
   So the message after an inspect says nothing about an update made before it: judge an update
   by the display, then by switching the unit off and on, not by an inspect.

7. For now this tool writes only the maker's own, unchanged packages to a unit; the known-sites file
   names them (docs/known-sites.md). \"The whole package\" above means such a package. The other way
   back is the maker's own update program.

8. The rescue image (a host image of this project in record 0). After every power-on it offers its
   own USB service for 60 s; without a client it then starts the vendor firmware. To go back to the
   vendor firmware, use this command and switch the unit off and on when the tool says so:
       COMMAND
   The whole vendor package is all you need, for --baseline too: the unit itself reports what it runs.
   The package has to be of the version that it reports for the panel firmware.
   If an update through the rescue image fails or is stopped, keep the unit switched on: the
   rescue image still runs and takes another update. Wait 5 s and run the same command again.
   If neither host copy can be read, keep the unit switched on. The tool then asks whether to unlock
   record 0, says what you risk, and does the unlock and the update on one connection. Do not unlock
   with another program and then start this one: that unlock ends with the new connection.
   If the rescue image does not appear, use the vendor firmware's update mode as in 1.";

#[cfg(test)]
mod tests {
    // TRLC-LINKS: REQ-SDK-051
    #[test]
    fn the_readme_opens_with_the_warning() {
        let words = |s: &str| {
            let plain = s.replace("**", "").replace("\n> ", "\n");
            plain.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let readme = include_str!("../../../README.md");
        let top = readme.split("\n\n").nth(1).unwrap();
        assert_eq!(words(top.trim_start_matches("> ")), words(super::WARNING));
    }

    /// The unlock and the update share one connection: no text sends the user to unlock first.
    // TRLC-LINKS: REQ-SDK-056, REQ-SDK-057
    #[test]
    fn an_unlock_is_never_advised_before_a_start_of_this_tool() {
        for t in [
            super::NEITHER_READABLE,
            &super::text(&super::Way::in_words()),
        ] {
            let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
            for want in [
                "o not unlock with another program and then start this one",
                "on one connection|the connection of the update",
                "switched on",
            ] {
                assert!(want.split('|').any(|w| t.contains(w)), "{want}: {t}");
            }
        }
        let q = super::UNLOCK_QUESTION;
        for want in [
            "THE RISK",
            "Nothing was written",
            "switched on",
            "again without an unlock",
        ] {
            assert!(q.contains(want), "{want}");
        }
    }

    // TRLC-LINKS: REQ-SDK-056, REQ-SDK-518
    #[test]
    fn mentions_fs6_fs12() {
        let full = super::text(&super::Way::in_words());
        assert!(super::BEFORE_WRITE.contains("recovery"));
        assert!(full.contains("power-cycle it before the next session"));
        // every text about recovery: update mode, the whole package, off and on
        for t in [super::RECOVER, &full, super::AFTER_WRITE] {
            for w in [
                "footswitches 6 and 12",
                "whole package",
                "switch the unit off and on",
            ] {
                assert!(t.contains(w), "{w}: {t}");
            }
        }
        // no text sends the user to `inspect` for a proof
        for t in [super::AFTER_WRITE, super::AFTER_NO_RESET] {
            assert!(t.contains("`hxupdate inspect` cannot"), "{t}");
        }
    }

    // TRLC-LINKS: REQ-SDK-522
    #[test]
    fn the_command_survives_a_shell() {
        let way = super::Way {
            log: "my log's.txt".into(),
            options: vec!["--runs".into(), "a b".into()],
            ..super::Way::in_words()
        };
        let line = super::command(&way);
        let script = format!("hxupdate() {{ printf '%s\\n' \"$@\"; }}\n{line}");
        let o = std::process::Command::new("sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        let words = String::from_utf8(o.stdout).unwrap();
        let want = "update\n--device\n--i-understand-the-risks\n--no-reset\n--log\nmy log's.txt\n\
                    --known-sites\nSITES\n--baseline\nBASELINE\n--runs\na b\nPACKAGE\n";
        assert_eq!(words, want);
        assert!(super::text(&way).contains(&line));
    }

    /// After an update: off and on, then the display; an inspect is no check.
    // TRLC-LINKS: REQ-SDK-056
    #[test]
    fn what_to_look_at_after_an_update() {
        let t = super::NO_INSPECT_AFTER;
        assert!(t.contains("Do not run `hxupdate inspect`") && t.contains("Update failed"));
        let t = super::AFTER_RESCUE_INSTALL;
        let (judge, cycle) = (t.find("Do not judge"), t.find("power-cycle"));
        assert!(judge.is_some() && judge < cycle, "{t}");
        assert!(t.contains("--wait-for-rescue"), "{t}");
        // on the rescue image the unit stays on after a failure
        let full = super::text(&super::Way::in_words());
        for t in [super::RESCUE_STAY_ON, &full] {
            let on = t.to_lowercase();
            assert!(on.contains("keep the unit switched on"), "{t}");
        }
        assert!(full.contains("--wait-for-rescue 120"));
    }
}
