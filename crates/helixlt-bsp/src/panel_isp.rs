// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Panel reprogramming through the MCU's ROM bootloader (spec 06 §2.1, §2.4; NXP UART ISP,
//! UM10470/UM10562), as transport-independent logic over [`IspIo`].
//!
//! Safety (spec 06 §2.1), enforced by [`check_image`] before any byte reaches the bootloader:
//! header magic, word count within the 18 erased sectors, checksum, the version the image
//! reports equals the header word (when the caller knows it), and no code-read-protection
//! pattern at flash 0x2FC (CRP1/2/3 or NO_ISP would end in-system programming for good).
//! Programming also needs a [`Permission`]; the SDK offers only the simulator permission.

/// Flash that `P 0 17` / `E 0 17` cover: 16 × 4 KiB + 2 × 32 KiB (spec 06 §2.4).
pub const FLASH_LIMIT: usize = 128 * 1024;
pub const MAGIC: u32 = 0x3132_3334;
/// RAM buffer of the copy procedure (0x1000_0200, spec 06 §2.4).
pub const RAM_BUF: u32 = 268_435_968;
pub const BLOCK: usize = 1024;
/// Code-read-protection word position and the patterns that must never be written.
pub const CRP_OFFSET: usize = 0x2FC;
pub const CRP_FORBIDDEN: [u32; 4] = [0x1234_5678, 0x8765_4321, 0x4321_8765, 0x4E69_7370];

/// Why an image or a session was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IspError {
    BadMagic,
    BadLength,
    BadChecksum,
    /// The image would lock out ISP (spec 06 §2.1 code-protection rule).
    CodeProtection(u32),
    /// The firmware reports a version other than the header word (spec 06 §2.1).
    VersionMismatch {
        header: u32,
        reported: u32,
    },
    /// No answer or an unexpected answer from the bootloader at the given step.
    Protocol(&'static str),
    /// A command returned a non-zero ISP status code.
    Status {
        step: &'static str,
        code: u32,
    },
    NotPermitted,
}

/// A checked image.
#[derive(Clone, Copy, Debug)]
pub struct Image<'a> {
    pub version: u32,
    /// Flash bytes (4·N), with vector word 7 to be fixed on the fly.
    pub flash: &'a [u8],
}

// TRLC-LINKS: REQ-SDK-206
fn le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Check a spec 06 §2.1 image (header + flash bytes). `reported_version`: the version the
/// firmware reports in READY, if the caller can tell (e.g. a symbol of the built ELF).
// ENGMODEL-LINKS: DO-SDK-BSP-PANEL-IMAGE
// TRLC-LINKS: REQ-SDK-206
pub fn check_image(hdr_image: &[u8], reported_version: Option<u32>) -> Result<Image<'_>, IspError> {
    let flash = image_flash(hdr_image)?;
    check_sum(hdr_image, flash)?;
    check_crp(flash)?;
    let version = le(hdr_image, 4);
    check_version(version, reported_version)?;
    Ok(Image { version, flash })
}

/// The flash bytes after the header: magic, then the word count against the image and the
/// 18 sectors.
// TRLC-LINKS: REQ-SDK-206
fn image_flash(hdr_image: &[u8]) -> Result<&[u8], IspError> {
    if hdr_image.len() < 16 || le(hdr_image, 0) != MAGIC {
        return Err(IspError::BadMagic);
    }
    let n = le(hdr_image, 8) as usize;
    let flash = hdr_image.get(16..16 + 4 * n).ok_or(IspError::BadLength)?;
    if n < 8 || 4 * n > FLASH_LIMIT {
        return Err(IspError::BadLength);
    }
    Ok(flash)
}

/// The header checksum (word 3) against the sum of the flash words.
// TRLC-LINKS: REQ-SDK-206
fn check_sum(hdr_image: &[u8], flash: &[u8]) -> Result<(), IspError> {
    let n = flash.len() / 4;
    let sum = (0..n).fold(0u32, |a, i| a.wrapping_add(le(flash, 4 * i)));
    if sum != le(hdr_image, 12) {
        return Err(IspError::BadChecksum);
    }
    Ok(())
}

/// No code-read-protection pattern at [`CRP_OFFSET`].
// TRLC-LINKS: REQ-SDK-206
fn check_crp(flash: &[u8]) -> Result<(), IspError> {
    if flash.len() < CRP_OFFSET + 4 {
        return Ok(());
    }
    let crp = le(flash, CRP_OFFSET);
    if CRP_FORBIDDEN.contains(&crp) {
        return Err(IspError::CodeProtection(crp));
    }
    Ok(())
}

/// The version the firmware reports, if known, equals the header word.
// TRLC-LINKS: REQ-SDK-206
fn check_version(version: u32, reported_version: Option<u32>) -> Result<(), IspError> {
    match reported_version {
        Some(r) if r != version => Err(IspError::VersionMismatch {
            header: version,
            reported: r,
        }),
        _ => Ok(()),
    }
}

/// Vector word 7 that makes words 0–7 sum to zero (spec 06 §2.1).
// TRLC-LINKS: REQ-SDK-205
pub fn word7(flash: &[u8]) -> u32 {
    (0..7)
        .fold(0u32, |a, i| a.wrapping_add(le(flash, 4 * i)))
        .wrapping_neg()
}

/// UU-encode up to 45 bytes as one ISP data line without CR LF (spec 06 §2.4: length
/// character, 4 characters per 3 bytes, value 0 as '`'). Returns the length.
// TRLC-LINKS: REQ-SDK-205
pub fn uu_line(data: &[u8], out: &mut [u8; 61]) -> usize {
    assert!(data.len() <= 45);
    let enc = |v: u8| if v == 0 { b'`' } else { v + 0x20 };
    out[0] = enc(data.len() as u8);
    let mut k = 1;
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let q = [
            b[0] >> 2,
            ((b[0] & 3) << 4) | (b[1] >> 4),
            ((b[1] & 0xF) << 2) | (b[2] >> 6),
            b[2] & 0x3F,
        ];
        for v in q {
            out[k] = enc(v);
            k += 1;
        }
    }
    k
}

/// Byte transport to the bootloader.
pub trait IspIo {
    fn send(&mut self, bytes: &[u8]);
    /// Next received byte, or `None` after the transport's timeout.
    fn recv(&mut self) -> Option<u8>;
}

/// Where programming is allowed. There is deliberately no variant for a real unit: writing a
/// unit's panel goes through hxupdate's confirmed, logged mode, not through this module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    Simulator,
}

/// Collect received bytes until all `expect` tokens were seen in order (echo and reply may
/// interleave, spec 06 §2.4 / [`crate::panel_link::isp`]) or the transport times out.
// TRLC-LINKS: REQ-SDK-205
fn expect(io: &mut impl IspIo, expect: &[&str], step: &'static str) -> Result<(), IspError> {
    let mut buf = [0u8; 128];
    let mut n = 0;
    loop {
        if crate::panel_link::isp::tokens_match(&buf[..n], expect) {
            return Ok(());
        }
        let b = io.recv().ok_or(IspError::Protocol(step))?;
        if n == buf.len() {
            buf.copy_within(64.., 0);
            n -= 64;
        }
        buf[n] = b;
        n += 1;
    }
}

/// Read one status line (after echo is off) and require code 0.
// TRLC-LINKS: REQ-SDK-205
fn status(io: &mut impl IspIo, step: &'static str) -> Result<(), IspError> {
    let mut v: u32 = 0;
    let mut digits = 0;
    loop {
        let b = io.recv().ok_or(IspError::Protocol(step))?;
        match b {
            b'0'..=b'9' => {
                v = v.saturating_mul(10).saturating_add((b - b'0') as u32);
                digits += 1;
            }
            b'\r' | b'\n' if digits > 0 => break,
            _ => {}
        }
    }
    if v != 0 {
        return Err(IspError::Status { step, code: v });
    }
    Ok(())
}

// TRLC-LINKS: REQ-SDK-205
fn cmd(io: &mut impl IspIo, s: &[u8]) {
    io.send(s);
    io.send(b"\r\n");
}

// TRLC-LINKS: REQ-SDK-205
fn num(mut v: u32, out: &mut [u8; 10]) -> &[u8] {
    let mut i = out.len();
    loop {
        i -= 1;
        out[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    &out[i..]
}

/// Program a checked image (spec 06 §2.4 steps 2–4). The caller has already put the MCU into
/// its bootloader (step 1: P2.10 low through reset, 57 600 baud) and runs the normal start
/// afterwards (step 5).
// ENGMODEL-LINKS: IF-SDK-BSP-PANEL-ISP, DO-SDK-BSP-PANEL-IMAGE
// TRLC-LINKS: REQ-SDK-205
pub fn program(io: &mut impl IspIo, img: &Image, _perm: Permission) -> Result<(), IspError> {
    handshake(io)?;
    unlock_and_erase(io)?;
    // Step 4: 1024-byte blocks, word 7 fixed in block 0.
    let w7 = word7(img.flash).to_le_bytes();
    let blocks = img.flash.len().div_ceil(BLOCK);
    for k in 0..blocks {
        let block = block_image(img.flash, k, &w7);
        write_block(io, k, &block)?;
    }
    Ok(())
}

/// Step 2: synchronise, clock, echo off.
// TRLC-LINKS: REQ-SDK-205
fn handshake(io: &mut impl IspIo) -> Result<(), IspError> {
    io.send(b"?");
    expect(io, &["Synchronized"], "sync")?;
    cmd(io, b"Synchronized");
    expect(io, &["Synchronized", "OK"], "sync ack")?;
    cmd(io, b"12000");
    expect(io, &["12000", "OK"], "clock")?;
    cmd(io, b"A 0");
    expect(io, &["A 0", "0"], "echo off")
}

/// Step 3: unlock, prepare and erase sectors 0–17.
// TRLC-LINKS: REQ-SDK-205
fn unlock_and_erase(io: &mut impl IspIo) -> Result<(), IspError> {
    for (c, step) in [
        (&b"U 23130"[..], "unlock"),
        (b"P 0 17", "prepare"),
        (b"E 0 17", "erase"),
    ] {
        cmd(io, c);
        status(io, step)?;
    }
    Ok(())
}

/// Block `k` of the flash bytes, padded with zeros, word 7 replaced by `w7` in block 0.
// TRLC-LINKS: REQ-SDK-205
fn block_image(flash: &[u8], k: usize, w7: &[u8; 4]) -> [u8; BLOCK] {
    let mut block = [0u8; BLOCK];
    let src = &flash[k * BLOCK..flash.len().min((k + 1) * BLOCK)];
    block[..src.len()].copy_from_slice(src);
    if k == 0 {
        block[28..32].copy_from_slice(w7);
    }
    block
}

/// One block: into the RAM buffer in checksummed groups of lines, then copied to flash
/// offset `k · 1024`.
// TRLC-LINKS: REQ-SDK-205
fn write_block(io: &mut impl IspIo, k: usize, block: &[u8; BLOCK]) -> Result<(), IspError> {
    let mut nb = [0u8; 10];
    io.send(b"W ");
    io.send(num(RAM_BUF, &mut nb));
    cmd(io, b" 1024");
    status(io, "write to RAM")?;
    let lines: heapless_lines::Lines = heapless_lines::Lines::of(block);
    for group in 0..lines.groups() {
        send_group(io, &lines, group)?;
    }
    cmd(io, b"P 0 17");
    status(io, "prepare for copy")?;
    io.send(b"C ");
    io.send(num((k * BLOCK) as u32, &mut nb));
    io.send(b" ");
    io.send(num(RAM_BUF, &mut nb));
    cmd(io, b" 1024");
    status(io, "copy")
}

/// How often a group of lines is sent before the line counts as unusable.
const GROUP_TRIES: usize = 5;

/// The lines of group `group` and their checksum, again when the bootloader asks for it.
// TRLC-LINKS: REQ-SDK-205
fn send_group(
    io: &mut impl IspIo,
    lines: &heapless_lines::Lines,
    group: usize,
) -> Result<(), IspError> {
    for _ in 0..GROUP_TRIES {
        let sum = send_lines(io, lines, group);
        let mut nb = [0u8; 10];
        cmd(io, num(sum, &mut nb));
        if checksum_accepted(io)? {
            return Ok(());
        }
    }
    Err(IspError::Protocol("block checksum refused"))
}

/// The UU-encoded lines of group `group`; returns the byte sum.
// TRLC-LINKS: REQ-SDK-205
fn send_lines(io: &mut impl IspIo, lines: &heapless_lines::Lines, group: usize) -> u32 {
    let mut sum = 0u32;
    for line in lines.group(group) {
        let mut out = [0u8; 61];
        let n = uu_line(line, &mut out);
        cmd(io, &out[..n]);
        sum += line.iter().map(|&b| b as u32).sum::<u32>();
    }
    sum
}

/// The answer to a group checksum: OK (true) or RESEND (false).
// TRLC-LINKS: REQ-SDK-205
fn checksum_accepted(io: &mut impl IspIo) -> Result<bool, IspError> {
    let mut tok = [0u8; 8];
    let t = reply_token(io, &mut tok)?;
    match &tok[..t] {
        b"OK" => Ok(true),
        b"RESEND" => Ok(false),
        _ => Err(IspError::Protocol("block checksum reply")),
    }
}

/// The first non-empty line into `tok` (truncated to its length); returns the length.
// TRLC-LINKS: REQ-SDK-205
fn reply_token(io: &mut impl IspIo, tok: &mut [u8; 8]) -> Result<usize, IspError> {
    let mut t = 0;
    loop {
        let b = io.recv().ok_or(IspError::Protocol("block checksum"))?;
        let eol = b == b'\r' || b == b'\n';
        if eol && t > 0 {
            return Ok(t);
        }
        if !eol && t < tok.len() {
            tok[t] = b;
            t += 1;
        }
    }
}

/// Splitting a block into 45-byte lines and groups of 20 lines (spec 06 §2.4).
mod heapless_lines {
    pub struct Lines<'a> {
        block: &'a [u8],
    }
    impl<'a> Lines<'a> {
        // TRLC-LINKS: REQ-SDK-205
        pub fn of(block: &'a [u8]) -> Self {
            Self { block }
        }
        // TRLC-LINKS: REQ-SDK-205
        fn count(&self) -> usize {
            self.block.len().div_ceil(45)
        }
        // TRLC-LINKS: REQ-SDK-205
        pub fn groups(&self) -> usize {
            self.count().div_ceil(20)
        }
        // TRLC-LINKS: REQ-SDK-205
        pub fn group(&self, g: usize) -> impl Iterator<Item = &'a [u8]> + '_ {
            let first = g * 20;
            let last = (first + 20).min(self.count());
            (first..last).map(move |i| &self.block[i * 45..self.block.len().min((i + 1) * 45)])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn image(words: &[u32], version: u32) -> Vec<u8> {
        let sum = words.iter().fold(0u32, |a, w| a.wrapping_add(*w));
        let mut v = Vec::new();
        for w in [MAGIC, version, words.len() as u32, sum] {
            v.extend_from_slice(&w.to_le_bytes());
        }
        for w in words {
            v.extend_from_slice(&w.to_le_bytes());
        }
        v
    }

    // TRLC-LINKS: REQ-SDK-206
    #[test]
    fn image_checks() {
        let mut words = vec![0u32; 0x400];
        words[0] = 0x1000_7FE0;
        let ok = image(&words, 7);
        assert_eq!(check_image(&ok, Some(7)).unwrap().version, 7);
        assert_eq!(
            check_image(&ok, Some(8)).unwrap_err(),
            IspError::VersionMismatch {
                header: 7,
                reported: 8
            }
        );
        let mut bad = ok.clone();
        bad[12] ^= 1;
        assert_eq!(check_image(&bad, None).unwrap_err(), IspError::BadChecksum);
        for crp in CRP_FORBIDDEN {
            words[CRP_OFFSET / 4] = crp;
            assert_eq!(
                check_image(&image(&words, 7), None).unwrap_err(),
                IspError::CodeProtection(crp)
            );
        }
        assert_eq!(
            check_image(&image(&vec![0; FLASH_LIMIT / 4 + 1], 1), None).unwrap_err(),
            IspError::BadLength
        );
    }

    // TRLC-LINKS: REQ-SDK-205
    #[test]
    fn uuencode() {
        let mut out = [0u8; 61];
        // "Cat" → length char '#', then "0V%T" (standard uuencoding).
        let n = uu_line(b"Cat", &mut out);
        assert_eq!(&out[..n], b"#0V%T");
        let n = uu_line(&[0, 0, 0], &mut out);
        assert_eq!(&out[..n], b"#````");
    }

    /// A model of the ROM bootloader: echoes per character until `A 0` (interleaving echo and
    /// replies), handles W/data/C into a flash array.
    struct Rom {
        rx: VecDeque<u8>,
        line: Vec<u8>,
        echo: bool,
        synced: bool,
        flash: Vec<u8>,
        ram: Vec<u8>,
        data_left: usize,
        data_sum: u32,
        lines_in_group: usize,
        unlocked: bool,
        in_data: bool,
    }

    fn uudecode(l: &[u8]) -> Vec<u8> {
        let d = |c: u8| (c.wrapping_sub(0x20)) & 0x3F;
        let n = d(l[0]) as usize;
        let mut out = Vec::new();
        for q in l[1..].chunks(4) {
            let v: Vec<u8> = q.iter().map(|&c| d(c)).collect();
            out.push((v[0] << 2) | (v[1] >> 4));
            out.push((v[1] << 4) | (v[2] >> 2));
            out.push((v[2] << 6) | v[3]);
        }
        out.truncate(n);
        out
    }

    impl Rom {
        fn reply(&mut self, s: &str) {
            self.rx.extend(s.as_bytes());
            self.rx.extend(b"\r\n");
        }
        fn handle(&mut self, line: Vec<u8>) {
            let s = String::from_utf8(line.clone()).unwrap();
            if self.in_data {
                self.handle_data(&s, &line);
                return;
            }
            let p: Vec<&str> = s.split(' ').collect();
            match p[0] {
                "Synchronized" | "12000" => self.reply("OK"),
                "A" | "U" | "P" | "E" => self.setting(p[0]),
                "W" | "C" => self.transfer(&p),
                _ => panic!("unexpected {s}"),
            }
        }
        /// A data line or, after 20 lines or the last one, the group checksum.
        fn handle_data(&mut self, s: &str, line: &[u8]) {
            let checksum_due =
                self.lines_in_group == 20 || (self.data_left == 0 && self.lines_in_group > 0);
            if checksum_due {
                self.group_checksum(s);
            } else {
                let d = uudecode(line);
                self.data_sum += d.iter().map(|&b| b as u32).sum::<u32>();
                self.ram.extend(&d);
                self.data_left -= d.len();
                self.lines_in_group += 1;
            }
        }
        fn group_checksum(&mut self, s: &str) {
            let sum: u32 = s.parse().unwrap();
            assert_eq!(sum, self.data_sum);
            self.data_sum = 0;
            self.lines_in_group = 0;
            if self.data_left == 0 {
                self.in_data = false;
            }
            self.reply("OK");
        }
        /// Echo off, unlock, prepare, erase: status 0.
        fn setting(&mut self, c: &str) {
            match c {
                "A" => self.echo = false,
                "U" => self.unlocked = true,
                "E" => {
                    assert!(self.unlocked);
                    self.flash.iter_mut().for_each(|b| *b = 0xFF);
                }
                _ => {}
            }
            self.reply("0")
        }
        /// Write to RAM (`W`) or copy RAM to flash (`C`): status 0.
        fn transfer(&mut self, p: &[&str]) {
            if p[0] == "W" {
                assert_eq!(p[1], "268435968");
                self.ram.clear();
                self.data_left = p[2].parse().unwrap();
                self.in_data = true;
            } else {
                let a: usize = p[1].parse().unwrap();
                self.flash[a..a + 1024].copy_from_slice(&self.ram);
            }
            self.reply("0")
        }
        fn byte(&mut self, b: u8) {
            if !self.synced {
                assert_eq!(b, b'?');
                self.synced = true;
                self.reply("Synchronized");
                return;
            }
            // Per-character echo, before the reply is queued: the CR echo comes first, the LF
            // echo after the reply (the interleaving of spec 06 §2.4).
            if self.echo && b != b'\n' {
                self.rx.push_back(b);
            }
            if b == b'\n' {
                self.end_line();
            } else if b != b'\r' {
                self.line.push(b);
            }
        }
        fn end_line(&mut self) {
            let l = std::mem::take(&mut self.line);
            let echo = self.echo;
            self.handle(l);
            if echo {
                self.rx.push_back(b'\n');
            }
        }
    }

    impl IspIo for Rom {
        fn send(&mut self, bytes: &[u8]) {
            for &b in bytes {
                self.byte(b);
            }
        }
        fn recv(&mut self) -> Option<u8> {
            self.rx.pop_front()
        }
    }

    // TRLC-LINKS: REQ-SDK-205
    #[test]
    fn program_through_rom_model() {
        let words: Vec<u32> = (0..0x500u32).map(|i| i.wrapping_mul(0x9E37_79B9)).collect();
        let mut w = words.clone();
        w[CRP_OFFSET / 4] = 0;
        let img_bytes = image(&w, 0x0001_0000);
        let img = check_image(&img_bytes, Some(0x0001_0000)).unwrap();
        let mut rom = Rom {
            rx: VecDeque::new(),
            line: Vec::new(),
            echo: true,
            synced: false,
            flash: vec![0; FLASH_LIMIT],
            ram: Vec::new(),
            data_left: 0,
            data_sum: 0,
            lines_in_group: 0,
            unlocked: false,
            in_data: false,
        };
        program(&mut rom, &img, Permission::Simulator).unwrap();
        let n = img.flash.len();
        assert_eq!(&rom.flash[32..n], &img.flash[32..]);
        let sum = (0..8).fold(0u32, |a, i| a.wrapping_add(le(&rom.flash, 4 * i)));
        assert_eq!(sum, 0, "vector checksum");
    }

    /// A line on which every group arrives damaged: the loader asks for it again each time.
    struct Noisy {
        answer: core::iter::Cycle<std::vec::IntoIter<u8>>,
        sums: usize,
    }
    impl IspIo for Noisy {
        fn send(&mut self, bytes: &[u8]) {
            self.sums += usize::from(bytes == b"0");
        }
        fn recv(&mut self) -> Option<u8> {
            self.answer.next()
        }
    }

    // TRLC-LINKS: REQ-SDK-205
    #[test]
    fn a_line_that_stays_noisy_ends_the_programming() {
        let mut io = Noisy {
            answer: b"RESEND\r\n".to_vec().into_iter().cycle(),
            sums: 0,
        };
        let lines = heapless_lines::Lines::of(&[0; 45]);
        let r = send_group(&mut io, &lines, 0);
        assert_eq!(r, Err(IspError::Protocol("block checksum refused")));
        assert_eq!(io.sums, GROUP_TRIES);
        // a status that is no number of the loader
        io.answer = b"99999999999\r\n".to_vec().into_iter().cycle();
        let code = u32::MAX;
        assert_eq!(
            status(&mut io, "x"),
            Err(IspError::Status { step: "x", code })
        );
    }
}
