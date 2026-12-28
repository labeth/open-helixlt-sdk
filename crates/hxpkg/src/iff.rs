// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! IFF `FORM` container (spec 01 §1).

use crate::literals::{FORM_TYPE, IFF_FORM};
use crate::Error;

/// One chunk: 4-byte id and its body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub id: [u8; 4],
    pub body: Vec<u8>,
}

/// Layout facts a byte-identical writer needs to reproduce (spec 01 §1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// The last chunk had odd length and no pad byte (3.80.0 does this).
    pub last_unpadded: bool,
    /// Bytes after the FORM (not part of the container).
    pub trailing: usize,
}

// TRLC-LINKS: REQ-SDK-040
fn be32(b: &[u8], o: usize) -> u32 {
    let mut be = [0; 4];
    be.copy_from_slice(&b[o..][..4]);
    u32::from_be_bytes(be)
}

/// Parse a `FORM`/`L6FF` file into its chunks. A missing pad byte after the last odd-length
/// chunk is accepted (spec 01 §1: "a reader must accept the missing final pad byte").
// TRLC-LINKS: REQ-SDK-040
pub fn parse(data: &[u8]) -> Result<(Vec<Chunk>, Layout), Error> {
    let end = form_end(data)?;
    let mut chunks = Vec::new();
    let mut o = 12;
    let mut last_unpadded = false;
    while o < end {
        let (chunk, next) = read_chunk(data, o, end)?;
        let odd = chunk.body.len() & 1 == 1;
        chunks.push(chunk);
        last_unpadded |= odd && next == end;
        o = if odd && next != end { next + 1 } else { next };
    }
    Ok((
        chunks,
        Layout {
            last_unpadded,
            trailing: data.len() - end,
        },
    ))
}

/// Check the `FORM`/`L6FF` header; the offset just past the FORM.
// TRLC-LINKS: REQ-SDK-040
fn form_end(data: &[u8]) -> Result<usize, Error> {
    if data.len() < 12 || data[..4] != IFF_FORM {
        return Err(Error::Format("not an IFF FORM".into()));
    }
    let form_len = be32(data, 4) as usize;
    if data[8..12] != FORM_TYPE {
        return Err(Error::Format(format!("form type {:?}", &data[8..12])));
    }
    8usize
        .checked_add(form_len)
        .filter(|&e| e <= data.len() && e >= 12)
        .ok_or_else(|| Error::Format("FORM length beyond file end".into()))
}

/// The chunk at `o` (inside a FORM ending at `end`) and the offset just past its body.
// TRLC-LINKS: REQ-SDK-040
fn read_chunk(data: &[u8], o: usize, end: usize) -> Result<(Chunk, usize), Error> {
    if end - o < 8 {
        return Err(Error::Format(format!("truncated chunk header at {o:#x}")));
    }
    let mut id = [0u8; 4];
    id.copy_from_slice(&data[o..o + 4]);
    let len = be32(data, o + 4) as usize;
    let start = o + 8;
    if len > end - start {
        return Err(Error::Format(format!(
            "chunk {} overruns FORM",
            String::from_utf8_lossy(&id)
        )));
    }
    let chunk = Chunk {
        id,
        body: data[start..start + len].to_vec(),
    };
    Ok((chunk, start + len))
}

/// Write a `FORM`/`L6FF` file. With `pad_last == false` an odd-length last chunk gets no pad
/// byte and the FORM length is file length − 8 (the 3.80.0 layout, spec 01 §1).
// TRLC-LINKS: REQ-SDK-040
pub fn build(chunks: &[Chunk], pad_last: bool) -> Vec<u8> {
    let body_len: usize = 4 + chunks
        .iter()
        .enumerate()
        .map(|(i, c)| {
            8 + c.body.len()
                + usize::from(c.body.len() & 1 == 1 && (pad_last || i + 1 != chunks.len()))
        })
        .sum::<usize>();
    let mut out = Vec::with_capacity(8 + body_len);
    out.extend_from_slice(&IFF_FORM);
    out.extend_from_slice(&(body_len as u32).to_be_bytes());
    out.extend_from_slice(&FORM_TYPE);
    for (i, c) in chunks.iter().enumerate() {
        out.extend_from_slice(&c.id);
        out.extend_from_slice(&(c.body.len() as u32).to_be_bytes());
        out.extend_from_slice(&c.body);
        if c.body.len() & 1 == 1 && (pad_last || i + 1 != chunks.len()) {
            out.push(0);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(id: &[u8; 4], n: usize) -> Chunk {
        Chunk {
            id: *id,
            body: (0..n as u8).collect(),
        }
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn roundtrip_odd_last_unpadded() {
        let c = vec![ch(b"HEAD", 3), ch(b"data", 5)];
        let f = build(&c, false);
        assert_eq!(f.len(), 12 + 8 + 4 + 8 + 5);
        assert_eq!(be32(&f, 4) as usize, f.len() - 8);
        let (p, l) = parse(&f).unwrap();
        assert_eq!(p, c);
        assert!(l.last_unpadded);
        let g = build(&c, true);
        let (p2, l2) = parse(&g).unwrap();
        assert_eq!(p2, c);
        assert!(!l2.last_unpadded);
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn rejects_garbage() {
        assert!(parse(b"").is_err());
        assert!(parse(b"FORM\0\0\0\x04XXXX").is_err());
        let mut f = build(&[ch(b"data", 4)], false);
        f[4..8].copy_from_slice(&0xffff_fff0u32.to_be_bytes());
        assert!(parse(&f).is_err());
        let mut g = build(&[ch(b"data", 4)], false);
        g[16..20].copy_from_slice(&100u32.to_be_bytes());
        assert!(parse(&g).is_err());
    }
}
