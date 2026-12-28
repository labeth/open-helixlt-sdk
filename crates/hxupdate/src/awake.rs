// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Keeps the computer awake while a unit is written: a computer that falls asleep in the middle of
//! a record leaves that partition without its header (spec 08 §7.4). The system's own tool holds the sleep off for
//! as long as [`Awake`] lives. Where that is not possible the caller asks the user, or refuses on
//! battery ([`without_hold`]).

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};

/// What the held tool runs: it says that it was started, which happens only once the sleep is held
/// off, and lives until this program closes its input or ends.
const HOLD: [&str; 3] = ["sh", "-c", "echo held; exec cat"];

/// The tool that holds the sleep off on this system, before [`HOLD`]; `None`: we know of none.
// TRLC-LINKS: REQ-SDK-523
pub fn tool() -> Option<&'static [&'static str]> {
    if cfg!(target_os = "linux") {
        Some(&[
            "systemd-inhibit",
            "--what=sleep:idle:handle-lid-switch",
            "--who=hxupdate",
            "--why=writing the firmware of a unit",
            "--mode=block",
        ])
    } else if cfg!(target_os = "macos") {
        // -i: no sleep when idle, -s: none on mains power either
        Some(&["caffeinate", "-i", "-s"])
    } else {
        None
    }
}

/// The computer does not fall asleep by itself while this lives.
#[derive(Debug)]
pub struct Awake {
    child: Child,
    input: Option<ChildStdin>,
}

impl Awake {
    /// Hold the sleep off with `tool`. An error if it does not start or gives up at once.
    // TRLC-LINKS: REQ-SDK-523
    pub fn hold(tool: Option<&[&str]>) -> Result<Self, String> {
        let (program, args) = tool
            .and_then(<[&str]>::split_first)
            .ok_or("no way to hold off the sleep is known for this system")?;
        let mut child = Command::new(program)
            .args(args)
            .args(HOLD)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("{program}: {e}"))?;
        let input = child.stdin.take();
        let mut said = String::new();
        if let Some(out) = child.stdout.take() {
            let _ = BufReader::new(out).read_line(&mut said);
        }
        let held = Self { child, input };
        if said.trim_end() == "held" {
            Ok(held)
        } else {
            Err(format!("{program} did not hold off the sleep"))
        }
    }

    /// The tool still runs.
    // TRLC-LINKS: REQ-SDK-523
    pub fn holds(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Awake {
    // TRLC-LINKS: REQ-SDK-523
    fn drop(&mut self) {
        // the end of its input ends `cat`, and with it the hold
        drop(self.input.take());
        let _ = self.child.wait();
    }
}

/// What the computer runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Mains,
    Battery,
    Unknown,
}

/// Where Linux lists the power supplies.
pub const SUPPLIES: &str = "/sys/class/power_supply";

/// The power supply as Linux tells it in `dir`: a mains supply that is online, or one that is not.
// TRLC-LINKS: REQ-SDK-523
pub fn power(dir: &Path) -> Power {
    let word = |p: &Path, name: &str| {
        let text = std::fs::read_to_string(p.join(name)).unwrap_or_default();
        text.trim().to_string()
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Power::Unknown;
    };
    let mains: Vec<bool> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| matches!(word(p, "type").as_str(), "Mains" | "USB"))
        .map(|p| word(&p, "online") != "0")
        .collect();
    match (mains.is_empty(), mains.contains(&true)) {
        (true, _) => Power::Unknown,
        (false, true) => Power::Mains,
        (false, false) => Power::Battery,
    }
}

/// What the user types when the sleep cannot be held off.
pub const PHRASE: &str = "SLEEP IS OFF";

/// The sleep is not held off (`why`): refused on battery, else the user has to say that the sleep
/// is switched off in the system's settings.
// TRLC-LINKS: REQ-SDK-523
pub fn without_hold(
    why: &str,
    power: Power,
    (mut input, mut out): (impl BufRead, impl Write),
) -> Result<(), String> {
    if power == Power::Battery {
        return Err(format!(
            "the computer runs on battery and its sleep cannot be held off ({why}): connect its \
             power supply, switch its sleep off, and start again"
        ));
    }
    let question = format!(
        "The computer's sleep cannot be held off ({why}). If it falls asleep during the update, the \
         unit is left with a damaged partition. Switch the sleep off in the system's settings, also \
         for the closed lid, then type `{PHRASE}`: "
    );
    let asked = out
        .write_all(question.as_bytes())
        .and_then(|()| out.flush());
    let mut line = String::new();
    let answered = asked.is_ok() && input.read_line(&mut line).is_ok();
    if answered && line.trim_end_matches(['\r', '\n']) == PHRASE {
        Ok(())
    } else {
        Err("not confirmed that the computer's sleep is off".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-523
    #[test]
    fn the_hold_lasts_as_long_as_its_owner() {
        // `env` starts what follows, as the real tools do
        let mut a = Awake::hold(Some(&["env"])).unwrap();
        assert!(a.holds());
        let id = a.child.id();
        drop(a);
        assert!(!Path::new(&format!("/proc/{id}")).exists());
    }

    // TRLC-LINKS: REQ-SDK-523
    #[test]
    fn a_tool_that_is_missing_or_gives_up_holds_nothing() {
        for (tool, why) in [
            (None, "no way"),
            (Some(&["/nonexistent/tool"][..]), "/nonexistent/tool"),
            (Some(&["false"][..]), "did not hold"),
        ] {
            let e = Awake::hold(tool).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
    }

    // TRLC-LINKS: REQ-SDK-523
    #[test]
    fn the_power_supply_is_read() {
        let d = std::env::temp_dir().join(format!("hxupdate-power-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(power(&d), Power::Unknown);
        let supply = |name: &str, kind: &str, online: &str| {
            std::fs::create_dir_all(d.join(name)).unwrap();
            std::fs::write(d.join(name).join("type"), kind).unwrap();
            std::fs::write(d.join(name).join("online"), online).unwrap();
        };
        // a desktop computer names no mains supply, at most the battery of a mouse
        supply("mouse", "Battery\n", "1\n");
        assert_eq!(power(&d), Power::Unknown);
        supply("AC", "Mains\n", "0\n");
        assert_eq!(power(&d), Power::Battery);
        supply("usb", "USB\n", "1\n");
        assert_eq!(power(&d), Power::Mains);
        std::fs::remove_dir_all(&d).unwrap();
    }

    // TRLC-LINKS: REQ-SDK-523
    #[test]
    fn without_a_hold_the_user_is_asked_and_a_battery_refuses() {
        let ask = |power, typed: &str| {
            let mut out = Vec::new();
            let r = without_hold("no tool", power, (typed.as_bytes(), &mut out));
            (r, String::from_utf8(out).unwrap())
        };
        for power in [Power::Mains, Power::Unknown] {
            let (r, shown) = ask(power, "SLEEP IS OFF\n");
            assert!(r.is_ok() && shown.contains("no tool"), "{shown}");
            for typed in ["", "\n", "yes\n", "sleep is off\n"] {
                assert!(ask(power, typed).0.is_err(), "{typed:?}");
            }
        }
        let (r, shown) = ask(Power::Battery, "SLEEP IS OFF\n");
        assert!(r.unwrap_err().contains("on battery") && shown.is_empty());
    }
}
