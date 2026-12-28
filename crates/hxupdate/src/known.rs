// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The known-sites file (docs/known-sites.md): what the gate has to know about the firmware on a
//! unit and cannot know by itself. It names the accesses to memory the simulator does not model
//! that a run may make without depending on it, and the vendor images the gate accepts.
//!
//! The file comes from the user (`--known-sites`); this program holds no such list. Without one
//! the gate refuses. The format is strict and its limits are narrow, so that no file can declare
//! everything known: every site is one exact address, with a count and a latest time.

use std::path::Path;

use crate::gate::{IdentSite, RomSite, IDENT_READ_CMDS};

/// The first line of a known-sites file.
pub const HEADER: &str = "known-sites 1";

/// The most boot-ROM sites, and the most identity-device sites, a file may name.
pub const MAX_SITES: usize = 8;
/// The most vendor host images, and the most vendor packages, a file may name.
pub const MAX_IMAGES: usize = 4;
/// The most reads a boot-ROM site may allow.
pub const MAX_ROM_READS: u64 = 64;
/// The most transactions an identity-device site may allow.
pub const MAX_IDENT_COUNT: u64 = 16;
/// The most bytes an identity-device site may read at once.
pub const MAX_IDENT_LEN: u64 = 8;
/// The latest time (seconds from power-on) a site may allow.
pub const MAX_BEFORE: f64 = 10.0;
/// The host MCU's boot ROM: address and size.
const BOOT_ROM: std::ops::Range<u64> = 0x1040_0000..0x1041_0000;

/// A group of boot-ROM reads a run may make: who reads what, at most how often, and the latest
/// time (seconds) of its last read.
#[derive(Clone, Debug, PartialEq)]
struct RomRead {
    master: String,
    pc: u64,
    addr: u64,
    phys: u64,
    max: u64,
    before: f64,
}

/// A group of identity-device transactions a run may make.
#[derive(Clone, Debug, PartialEq)]
struct Ident {
    cmd: u8,
    addr: Option<u8>,
    len: u64,
    outcome: String,
    /// The exact number of such transactions, if bounded.
    count: Option<u64>,
    /// The latest time (seconds) of the last one, if bounded.
    before: Option<f64>,
}

/// A vendor image: the SHA-256 of its bytes (lower-case hex) and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Image {
    sha256: String,
    name: String,
}

/// The contents of a known-sites file. The default, no file, knows nothing: every check with it
/// refuses.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    sha256: Option<String>,
    rom: Vec<RomRead>,
    ident: Vec<Ident>,
    hosts: Vec<Image>,
    packages: Vec<Image>,
}

impl Known {
    /// The list in the file at `path`.
    // ENGMODEL-LINKS: IF-SDK-UPD-KNOWN-SITES, DO-SDK-UPD-KNOWN-SITES
    // TRLC-LINKS: REQ-SDK-052
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path);
        text.map_err(|e| e.to_string())
            .and_then(|t| Self::parse(&t))
            .map_err(|e| format!("known-sites file {}: {e}", path.display()))
    }

    /// The list a file's `text` holds: the header line, then one entry per line; empty lines and
    /// `#` lines are skipped. At least one boot-ROM and one identity-device site.
    // TRLC-LINKS: REQ-SDK-052
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = (1usize..).zip(text.lines());
        if lines.next().map(|(_, l)| l) != Some(HEADER) {
            return Err(format!("the first line is not `{HEADER}`"));
        }
        let mut k = Self {
            sha256: Some(hxpkg::checksum::sha256_hex(text.as_bytes())),
            ..Self::default()
        };
        for (n, l) in lines.filter(|(_, l)| !l.is_empty() && !l.starts_with('#')) {
            k.entry(l).map_err(|e| format!("line {n}: {e}"))?;
        }
        if k.rom.is_empty() || k.ident.is_empty() {
            return Err("needs at least one `rom` and one `ident` entry".into());
        }
        Ok(k)
    }

    // TRLC-LINKS: REQ-SDK-052
    fn entry(&mut self, line: &str) -> Result<(), String> {
        let (kind, rest) = line.split_once(' ').unwrap_or((line, ""));
        match kind {
            "rom" => add(&mut self.rom, rom_entry(rest)?),
            "ident" => add(&mut self.ident, ident_entry(rest)?),
            "host" => add(&mut self.hosts, image(rest)?),
            "package" => add(&mut self.packages, image(rest)?),
            _ => Err(format!("unknown entry `{kind}`")),
        }
    }

    /// The SHA-256 of the file, which evidence made with it names; an error without a file.
    // TRLC-LINKS: REQ-SDK-052
    pub fn sha256(&self) -> Result<&str, String> {
        self.sha256.as_deref().ok_or_else(|| {
            "no known-sites file (--known-sites FILE, docs/known-sites.md): without it no \
             simulator run counts as evidence"
                .to_string()
        })
    }

    /// One reported group of boot-ROM reads is at a known site and within its bounds.
    // TRLC-LINKS: REQ-SDK-052
    pub fn check_rom(&self, x: &RomSite) -> Result<(), String> {
        let k = self.rom.iter().find(|k| k.matches(x)).ok_or_else(|| {
            format!(
                "the run read the unmodelled boot ROM from an unknown site: {x:?}; only the \
                 reads in the known-sites file are allowed"
            )
        })?;
        if !k.allows(x) {
            return Err(format!(
                "boot-ROM reads at a known site outside its bounds (at most {} reads, the last \
                 before {} s): {x:?}",
                k.max, k.before
            ));
        }
        Ok(())
    }

    /// One reported group of identity-device transactions is a read command at a known site and
    /// within its bounds.
    // TRLC-LINKS: REQ-SDK-052
    pub fn check_ident(&self, x: &IdentSite) -> Result<(), String> {
        let Some(cmd) = x.cmd.filter(|c| IDENT_READ_CMDS.contains(c)) else {
            return Err(format!(
                "an identity-device transaction with a command byte that is not a read command: \
                 {x:?}"
            ));
        };
        let k = self
            .ident
            .iter()
            .find(|k| k.matches(cmd, x))
            .ok_or_else(|| {
                format!("an identity-device transaction not in the known-sites file: {x:?}")
            })?;
        if !k.allows(x) {
            return Err(format!(
                "identity-device transactions at a known site outside its bounds (count {:?}, \
                 last before {:?} s): {x:?}",
                k.count, k.before
            ));
        }
        Ok(())
    }

    /// The name of the known vendor host image with this SHA-256 (of the record 0/1 image).
    // TRLC-LINKS: REQ-SDK-052
    pub fn vendor_host(&self, sha256: &str) -> Option<&str> {
        named(&self.hosts, sha256)
    }

    /// The name of the known complete vendor package with this SHA-256 (of the archive).
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-507
    pub fn vendor_package(&self, sha256: &str) -> Option<&str> {
        named(&self.packages, sha256)
    }
}

// TRLC-LINKS: REQ-SDK-052
fn named<'a>(images: &'a [Image], sha256: &str) -> Option<&'a str> {
    let found = images.iter().find(|i| i.sha256 == sha256);
    found.map(|i| i.name.as_str())
}

/// An entry of one kind.
trait Entry {
    /// The most entries of the kind.
    const MAX: usize;
    /// Both are about the same thing, whatever else they say.
    fn same(&self, o: &Self) -> bool;
}

/// Adds `x` unless `v` is full, or has an entry for the same thing.
// TRLC-LINKS: REQ-SDK-052
fn add<T: Entry>(v: &mut Vec<T>, x: T) -> Result<(), String> {
    if v.len() >= T::MAX {
        return Err(format!("more than {} entries of this kind", T::MAX));
    }
    if v.iter().any(|o| o.same(&x)) {
        return Err("the same site or image as an earlier line".into());
    }
    v.push(x);
    Ok(())
}

impl Entry for RomRead {
    const MAX: usize = MAX_SITES;

    // TRLC-LINKS: REQ-SDK-052
    fn same(&self, o: &Self) -> bool {
        (&self.master, self.pc, self.addr, self.phys) == (&o.master, o.pc, o.addr, o.phys)
    }
}

impl RomRead {
    /// The same master, pc, core and ROM address.
    // TRLC-LINKS: REQ-SDK-052
    fn matches(&self, x: &RomSite) -> bool {
        (&self.master, self.pc, self.addr, self.phys) == (&x.master, x.pc, x.addr, x.phys)
    }

    /// At most its count (and at least one), the last read before its time.
    // TRLC-LINKS: REQ-SDK-052
    fn allows(&self, x: &RomSite) -> bool {
        let time_ok = x.first <= x.last && x.last < self.before;
        (1..=self.max).contains(&x.count) && time_ok
    }
}

impl Entry for Ident {
    const MAX: usize = MAX_SITES;

    // TRLC-LINKS: REQ-SDK-052
    fn same(&self, o: &Self) -> bool {
        (self.cmd, self.addr, self.len, &self.outcome) == (o.cmd, o.addr, o.len, &o.outcome)
    }
}

impl Ident {
    /// The same command, address, length and outcome.
    // TRLC-LINKS: REQ-SDK-052
    fn matches(&self, cmd: u8, x: &IdentSite) -> bool {
        (self.cmd, self.addr, self.len, &self.outcome) == (cmd, x.addr, x.len, &x.outcome)
    }

    /// Its exact count and time, where it has them.
    // TRLC-LINKS: REQ-SDK-052
    fn allows(&self, x: &IdentSite) -> bool {
        let count_ok = x.count > 0 && self.count.is_none_or(|n| x.count == n);
        let time_ok = x.first <= x.last && self.before.is_none_or(|t| x.last < t);
        count_ok && time_ok
    }

    /// What was sent and what came back fit: a refused command has no address, a refused address
    /// has one, neither reads a byte and both have bounds; an answered read reads some.
    // TRLC-LINKS: REQ-SDK-052
    fn consistent(&self) -> bool {
        let bounded = self.count.is_some() && self.before.is_some();
        match (self.outcome.as_str(), self.addr, bounded) {
            ("ok", _, _) => (1..=MAX_IDENT_LEN).contains(&self.len),
            ("cmd_refused", None, true) | ("addr_refused", Some(_), true) => self.len == 0,
            _ => false,
        }
    }
}

impl Entry for Image {
    const MAX: usize = MAX_IMAGES;

    // TRLC-LINKS: REQ-SDK-052
    fn same(&self, o: &Self) -> bool {
        self.sha256 == o.sha256
    }
}

/// The values of `keys` in `rest`: `KEY=VALUE` words, all of them, in this order and separated
/// by one space; the last value is the rest of the line. None may be empty.
// TRLC-LINKS: REQ-SDK-052
fn values<'a, const N: usize>(rest: &'a str, keys: [&str; N]) -> Result<[&'a str; N], String> {
    let mut words = rest.splitn(N, ' ');
    let mut out = [""; N];
    for (slot, key) in out.iter_mut().zip(keys) {
        *slot = words
            .next()
            .and_then(|w| w.strip_prefix(key)?.strip_prefix('='))
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| format!("`{key}=` missing, empty or not in its place"))?;
    }
    Ok(out)
}

/// `value` read by `read`, or an error that names the field and what it may hold.
// TRLC-LINKS: REQ-SDK-052
fn field<T>(
    (key, value): (&str, &str),
    read: impl Fn(&str) -> Option<T>,
    want: &str,
) -> Result<T, String> {
    read(value).ok_or_else(|| format!("{key}={value}: {want}"))
}

/// `value`, or `None` for `-`.
// TRLC-LINKS: REQ-SDK-052
fn or_dash<T>(value: &str, read: impl Fn(&str) -> Option<T>) -> Option<Option<T>> {
    if value == "-" {
        return Some(None);
    }
    read(value).map(Some)
}

/// `0x` and exactly `digits` hexadecimal digits.
// TRLC-LINKS: REQ-SDK-052
fn hex(value: &str, digits: usize) -> Option<u64> {
    let h = value.strip_prefix("0x").filter(|h| is_hex(h, digits))?;
    u64::from_str_radix(h, 16).ok()
}

// TRLC-LINKS: REQ-SDK-052
fn is_hex(h: &str, digits: usize) -> bool {
    let lower = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    h.len() == digits && h.bytes().all(lower)
}

// TRLC-LINKS: REQ-SDK-052
fn byte(value: &str) -> Option<u8> {
    hex(value, 2).and_then(|b| u8::try_from(b).ok())
}

/// A count from 1 to `max`.
// TRLC-LINKS: REQ-SDK-052
fn count(value: &str, max: u64) -> Option<u64> {
    value.parse().ok().filter(|n| (1..=max).contains(n))
}

/// A time above 0, at most [`MAX_BEFORE`] (which no NaN or infinity is).
// TRLC-LINKS: REQ-SDK-052
fn time(value: &str) -> Option<f64> {
    let t: f64 = value.parse().ok()?;
    (t > 0.0 && t <= MAX_BEFORE).then_some(t)
}

const WANT_TIME: &str = "seconds above 0, at most 10";

// TRLC-LINKS: REQ-SDK-052
fn rom_entry(rest: &str) -> Result<RomRead, String> {
    let keys = ["master", "pc", "addr", "phys", "max", "before", "why"];
    let [master, pc, addr, phys, max, before, _] = values(rest, keys)?;
    let core = |v: &str| ["M4", "M0"].contains(&v).then(|| v.to_string());
    let code = |v: &str| hex(v, 8).filter(|pc| *pc != 0);
    let rom = |v: &str| hex(v, 8).filter(|a| BOOT_ROM.contains(a));
    let reads = |v: &str| count(v, MAX_ROM_READS);
    Ok(RomRead {
        master: field(("master", master), core, "M4 or M0")?,
        pc: field(("pc", pc), code, "0x and 8 digits, not 0")?,
        addr: field(("addr", addr), |v| hex(v, 8), "0x and 8 digits")?,
        phys: field(("phys", phys), rom, "an address in the boot ROM")?,
        max: field(("max", max), reads, "1 to 64")?,
        before: field(("before", before), time, WANT_TIME)?,
    })
}

// TRLC-LINKS: REQ-SDK-052
fn ident_entry(rest: &str) -> Result<Ident, String> {
    let keys = ["cmd", "addr", "len", "outcome", "count", "before", "why"];
    let [cmd, addr, len, outcome, n, before, _] = values(rest, keys)?;
    let read = |v: &str| byte(v).filter(|c| IDENT_READ_CMDS.contains(c));
    let address = |v: &str| or_dash(v, byte);
    let times = |v: &str| or_dash(v, |v| count(v, MAX_IDENT_COUNT));
    let k = Ident {
        cmd: field(("cmd", cmd), read, "a read command")?,
        addr: field(("addr", addr), address, "0x and 2 digits, or -")?,
        len: field(("len", len), |v| v.parse().ok(), "a number")?,
        outcome: outcome.to_string(),
        count: field(("count", n), times, "1 to 16, or -")?,
        before: field(("before", before), |v| or_dash(v, time), WANT_TIME)?,
    };
    if !k.consistent() {
        return Err(format!(
            "outcome={outcome} does not fit the other fields (docs/known-sites.md)"
        ));
    }
    Ok(k)
}

// TRLC-LINKS: REQ-SDK-052
fn image(rest: &str) -> Result<Image, String> {
    let [sha256, name] = values(rest, ["sha256", "name"])?;
    let sha = |v: &str| is_hex(v, 64).then(|| v.to_string());
    let word = |v: &str| (!v.contains(char::is_whitespace)).then(|| v.to_string());
    Ok(Image {
        sha256: field(("sha256", sha256), sha, "64 lower-case hexadecimal digits")?,
        name: field(("name", name), word, "one word")?,
    })
}

/// The example file of the tests and of docs/known-sites.md: invented values.
#[cfg(test)]
pub(crate) const EXAMPLE: &str = include_str!("../tests/data/known-sites.txt");

#[cfg(test)]
mod tests {
    use super::*;

    const ROM: &str = "rom master=M4 pc=0x28001000 addr=0x00000000 phys=0x10400000 max=1 \
                       before=0.1 why=start-up read";
    const B5: &str = "ident cmd=0xb5 addr=- len=0 outcome=cmd_refused count=3 before=8 why=probe";
    const BE: &str = "ident cmd=0xbe addr=- len=1 outcome=ok count=- before=- why=modelled read";
    const HOST: &str =
        "host sha256=1111111111111111111111111111111111111111111111111111111111111111 name=1.0";

    /// The example with `old` replaced; the text must be in it.
    fn with(old: &str, new: &str) -> String {
        assert!(EXAMPLE.contains(old), "{old}");
        EXAMPLE.replacen(old, new, 1)
    }

    /// `line` with `old` replaced, in the example.
    fn change(line: &str, old: &str, new: &str) -> String {
        assert!(line.contains(old), "{line}: {old}");
        with(line, &line.replacen(old, new, 1))
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn the_example_is_read() {
        let k = Known::parse(EXAMPLE).unwrap();
        let n = [k.rom.len(), k.ident.len(), k.hosts.len(), k.packages.len()];
        assert_eq!(n, [2, 5, 1, 1]);
        assert_eq!(k.sha256().unwrap().len(), 64);
        let names = |sha: &str| (k.vendor_host(sha), k.vendor_package(sha));
        assert_eq!(names(&"1".repeat(64)), (Some("1.0"), None));
        assert_eq!(names(&"2".repeat(64)), (None, Some("1.0")));
        // another file, if only by a comment, is another list
        let other = Known::parse(&format!("{EXAMPLE}# more\n")).unwrap();
        assert_ne!(k.sha256(), other.sha256());
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn a_file_without_sites_is_refused() {
        let sites = |kind: &str| -> String {
            let keep = |l: &&str| !l.starts_with(kind);
            EXAMPLE
                .lines()
                .filter(keep)
                .map(|l| format!("{l}\n"))
                .collect()
        };
        for text in [
            String::new(),
            HEADER.to_string(),
            format!("{HEADER}\n# nothing\n\n"),
            sites("rom"),
            sites("ident"),
            sites("known-sites"),
            with(HEADER, "known-sites 2"),
        ] {
            assert!(Known::parse(&text).is_err(), "{text}");
        }
        // images only add ways to install: a file may name none
        assert!(Known::parse(&sites("host")).is_ok());
        let e = Known::default().sha256().unwrap_err();
        assert!(e.contains("--known-sites"), "{e}");
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn a_rom_site_is_one_exact_address_with_bounds() {
        for (old, new) in [
            ("master=M4", "master=*"),
            ("master=M4", "master=DMA"),
            ("pc=0x28001000", "pc=0x00000000"),
            ("pc=0x28001000", "pc=*"),
            ("pc=0x28001000", "pc=0x28001000-0x28002000"),
            ("pc=0x28001000", "pc=0x2800100"),
            ("addr=0x00000000", "addr=-"),
            ("phys=0x10400000", "phys=0x10000000"),
            ("phys=0x10400000", "phys=0x10410000"),
            ("max=1", "max=0"),
            ("max=1", "max=65"),
            ("max=1", "max=-"),
            ("before=0.1", "before=0"),
            ("before=0.1", "before=10.1"),
            ("before=0.1", "before=inf"),
            ("before=0.1", "before=NaN"),
            ("before=0.1", "before=-"),
            (" why=start-up read", ""),
            ("why=start-up read", "why="),
            ("why=start-up read", "why= "),
            ("max=1 before=0.1", "before=0.1 max=1"),
            ("max=1", "max=1 max=1"),
            ("max=1", "max=1 more=1"),
            ("max=1", " max=1"),
        ] {
            assert!(
                Known::parse(&change(ROM, old, new)).is_err(),
                "{old} -> {new}"
            );
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn an_identity_site_is_a_read_command_with_bounds() {
        for (line, old, new) in [
            (B5, "cmd=0xb5", "cmd=0x4e"),
            (B5, "cmd=0xb5", "cmd=-"),
            (B5, "cmd=0xb5", "cmd=*"),
            (B5, "addr=-", "addr=0x40"),
            (B5, "len=0", "len=1"),
            (B5, "outcome=cmd_refused", "outcome=addr_refused"),
            (B5, "outcome=cmd_refused", "outcome=overrun"),
            (B5, "outcome=cmd_refused", "outcome=empty"),
            (B5, "outcome=cmd_refused", "outcome=*"),
            (B5, "count=3", "count=-"),
            (B5, "count=3", "count=17"),
            (B5, "count=3", "count=0"),
            (B5, "before=8", "before=-"),
            (B5, "before=8", "before=11"),
            (BE, "len=1", "len=0"),
            (BE, "len=1", "len=9"),
            (BE, "len=1", "len=-"),
        ] {
            assert!(
                Known::parse(&change(line, old, new)).is_err(),
                "{old} -> {new}"
            );
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn an_image_is_named_by_its_whole_hash() {
        for (old, new) in [
            ("sha256=1", "sha256="),
            ("sha256=1", "sha256=A"),
            ("sha256=1", "sha256=*"),
            ("name=1.0", "name="),
            ("name=1.0", "name=1.0 extra"),
        ] {
            assert!(
                Known::parse(&change(HOST, old, new)).is_err(),
                "{old} -> {new}"
            );
        }
    }

    /// Entry `i` of a kind, all different.
    fn numbered(kind: &str, i: usize) -> String {
        match kind {
            "rom" => ROM.replace("0x28001000", &format!("0x2900{i:04x}")),
            "ident" => BE.replace("addr=-", &format!("addr=0x{i:02x}")),
            _ => format!("{kind} sha256={i:064x} name=n"),
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn the_number_of_entries_is_limited() {
        for (kind, free, max) in [
            ("rom", MAX_SITES - 2, MAX_SITES),
            ("ident", MAX_SITES - 5, MAX_SITES),
            ("host", MAX_IMAGES - 1, MAX_IMAGES),
            ("package", MAX_IMAGES - 1, MAX_IMAGES),
        ] {
            let more = |n: usize| -> String {
                let lines = (0..n).map(|i| format!("{}\n", numbered(kind, i)));
                format!("{EXAMPLE}{}", lines.collect::<String>())
            };
            assert!(Known::parse(&more(free)).is_ok(), "{kind}");
            let e = Known::parse(&more(free.saturating_add(1))).unwrap_err();
            assert!(e.contains(&format!("more than {max}")), "{kind}: {e}");
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn a_site_named_twice_is_refused() {
        // a second line for a site could widen the first one's bounds
        for line in [
            ROM.replace("max=1", "max=64"),
            B5.replace("count=3", "count=4"),
            HOST.replace("name=1.0", "name=2.0"),
        ] {
            let e = Known::parse(&format!("{EXAMPLE}{line}\n")).unwrap_err();
            assert!(e.contains("earlier line"), "{e}");
        }
        for line in ["other x=1", "rom", "host"] {
            assert!(
                Known::parse(&format!("{EXAMPLE}{line}\n")).is_err(),
                "{line}"
            );
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn a_missing_or_empty_file_is_refused() {
        assert!(Known::parse("").is_err());
        let e = Known::load(Path::new("no/such/file")).unwrap_err();
        assert!(e.starts_with("known-sites file no/such/file: "), "{e}");
    }
}
