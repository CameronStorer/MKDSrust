//! ROM-hack patches: IPS, BPS and xdelta (VCDIFF, RFC 3284, with xdelta3's checksum extension), applied to the
//! player's own ROM. Hacks such as CTGP Nitro or Ermii Kart are shared as one of these; the patched ROM is then
//! built like the original (see the launcher's ROM hacks).

/// Which format a patch is in, from its first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Ips,
    Bps,
    Vcdiff,
}

pub fn format(patch: &[u8]) -> Option<Format> {
    if patch.starts_with(b"PATCH") {
        Some(Format::Ips)
    } else if patch.starts_with(b"BPS1") {
        Some(Format::Bps)
    } else if patch.starts_with(&[0xD6, 0xC3, 0xC4]) {
        Some(Format::Vcdiff)
    } else {
        None
    }
}

/// The file extensions a patch is shared with.
pub const EXTENSIONS: [&str; 5] = ["xdelta", "vcdiff", "delta", "bps", "ips"];

/// `source` with `patch` applied.
pub fn apply(source: &[u8], patch: &[u8]) -> Result<Vec<u8>, String> {
    match format(patch) {
        Some(Format::Ips) => ips(source, patch),
        Some(Format::Bps) => bps(source, patch),
        Some(Format::Vcdiff) => vcdiff(source, patch),
        None => Err("not an IPS, BPS or xdelta patch".into()),
    }
}

fn short() -> String {
    "the patch file ends too early (damaged or incomplete download?)".into()
}

// ---------------------------------------------------------------------------------------------
// IPS
// ---------------------------------------------------------------------------------------------

fn ips(source: &[u8], p: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = source.to_vec();
    let mut i = 5;
    let get = |i: usize, n: usize| p.get(i..i + n).ok_or_else(short);
    loop {
        let rec = get(i, 3)?;
        if rec == b"EOF" {
            i += 3;
            // An optional truncation size follows.
            if let Ok(t) = get(i, 3) {
                out.truncate(usize::from(t[0]) << 16 | usize::from(t[1]) << 8 | usize::from(t[2]));
            }
            return Ok(out);
        }
        let offset = usize::from(rec[0]) << 16 | usize::from(rec[1]) << 8 | usize::from(rec[2]);
        let size = get(i + 3, 2).map(|s| usize::from(s[0]) << 8 | usize::from(s[1]))?;
        i += 5;
        let (bytes, fill) = if size == 0 {
            let r = get(i, 3)?;
            i += 3;
            (usize::from(r[0]) << 8 | usize::from(r[1]), Some(r[2]))
        } else {
            (size, None)
        };
        if out.len() < offset + bytes {
            out.resize(offset + bytes, 0);
        }
        match fill {
            Some(b) => out[offset..offset + bytes].fill(b),
            None => {
                out[offset..offset + bytes].copy_from_slice(get(i, bytes)?);
                i += bytes;
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// BPS
// ---------------------------------------------------------------------------------------------

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, t) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    !bytes.iter().fold(!0u32, |c, &b| table[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8))
}

fn bps(source: &[u8], p: &[u8]) -> Result<Vec<u8>, String> {
    if p.len() < 16 {
        return Err(short());
    }
    let body = &p[..p.len() - 12];
    let word = |at: usize| u32::from_le_bytes(p[at..at + 4].try_into().unwrap());
    let (source_crc, target_crc, patch_crc) = (word(p.len() - 12), word(p.len() - 8), word(p.len() - 4));
    if crc32(&p[..p.len() - 4]) != patch_crc {
        return Err("the patch file is damaged (its checksum does not match)".into());
    }
    if crc32(source) != source_crc {
        return Err("this patch is for a different version of the game".into());
    }
    let mut i = 4;
    let mut number = || -> Result<u64, String> {
        let (mut value, mut shift) = (0u64, 1u64);
        loop {
            let b = *body.get(i).ok_or_else(short)?;
            i += 1;
            value = value.checked_add(u64::from(b & 0x7F) * shift).ok_or_else(short)?;
            if b & 0x80 != 0 {
                return Ok(value);
            }
            shift <<= 7;
            value += shift;
        }
    };
    let _source_size = number()?;
    let target_size = number()? as usize;
    let metadata = number()? as usize;
    drop(number);
    i += metadata;
    let mut out = Vec::with_capacity(target_size);
    let (mut source_rel, mut target_rel) = (0i64, 0i64);
    while i < body.len() {
        let mut number = || -> Result<u64, String> {
            let (mut value, mut shift) = (0u64, 1u64);
            loop {
                let b = *body.get(i).ok_or_else(short)?;
                i += 1;
                value = value.checked_add(u64::from(b & 0x7F) * shift).ok_or_else(short)?;
                if b & 0x80 != 0 {
                    return Ok(value);
                }
                shift <<= 7;
                value += shift;
            }
        };
        let data = number()?;
        let length = (data >> 2) as usize + 1;
        let signed = |n: u64| if n & 1 != 0 { -((n >> 1) as i64) } else { (n >> 1) as i64 };
        match data & 3 {
            0 => {
                let at = out.len();
                out.extend_from_slice(source.get(at..at + length).ok_or("the patch reads past the end of the game")?);
            }
            1 => {
                drop(number);
                out.extend_from_slice(body.get(i..i + length).ok_or_else(short)?);
                i += length;
            }
            2 => {
                source_rel += signed(number()?);
                let at = usize::try_from(source_rel).map_err(|_| short())?;
                out.extend_from_slice(source.get(at..at + length).ok_or("the patch reads past the end of the game")?);
                source_rel += length as i64;
            }
            _ => {
                target_rel += signed(number()?);
                for _ in 0..length {
                    let at = usize::try_from(target_rel).map_err(|_| short())?;
                    let b = *out.get(at).ok_or_else(short)?;
                    out.push(b);
                    target_rel += 1;
                }
            }
        }
    }
    if out.len() != target_size || crc32(&out) != target_crc {
        return Err("the patched game does not match what the patch expects".into());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// VCDIFF (xdelta)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Inst {
    kind: u8, // 0 none, 1 add, 2 run, 3 copy
    size: u8,
    mode: u8,
}

/// RFC 3284's default code table: each byte of the instruction section names one or two instructions.
fn code_table() -> [[Inst; 2]; 256] {
    let none = Inst::default();
    let mut t = [[none; 2]; 256];
    let one = |kind, size, mode| [Inst { kind, size, mode }, none];
    t[0] = one(2, 0, 0);
    t[1] = one(1, 0, 0);
    for s in 1..=17u8 {
        t[1 + s as usize] = one(1, s, 0);
    }
    let mut i = 19;
    for mode in 0..9u8 {
        t[i] = one(3, 0, mode);
        i += 1;
        for s in 4..=18u8 {
            t[i] = one(3, s, mode);
            i += 1;
        }
    }
    for mode in 0..6u8 {
        for add in 1..=4u8 {
            for copy in 4..=6u8 {
                t[i] = [Inst { kind: 1, size: add, mode: 0 }, Inst { kind: 3, size: copy, mode }];
                i += 1;
            }
        }
    }
    for mode in 6..9u8 {
        for add in 1..=4u8 {
            t[i] = [Inst { kind: 1, size: add, mode: 0 }, Inst { kind: 3, size: 4, mode }];
            i += 1;
        }
    }
    for mode in 0..9u8 {
        t[i] = [Inst { kind: 3, size: 4, mode }, Inst { kind: 1, size: 1, mode: 0 }];
        i += 1;
    }
    debug_assert_eq!(i, 256);
    t
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, String> {
        let b = *self.bytes.get(self.at).ok_or_else(short)?;
        self.at += 1;
        Ok(b)
    }
    /// RFC 3284 integer: base 128, most significant digit first, high bit set on all but the last.
    fn int(&mut self) -> Result<u64, String> {
        let mut v = 0u64;
        for _ in 0..10 {
            let b = self.byte()?;
            v = v.checked_mul(128).ok_or_else(short)? | u64::from(b & 0x7F);
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(short())
    }
    fn size(&mut self) -> Result<usize, String> {
        usize::try_from(self.int()?).map_err(|_| short())
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let s = self.bytes.get(self.at..self.at.checked_add(n).ok_or_else(short)?).ok_or_else(short)?;
        self.at += n;
        Ok(s)
    }
    fn done(&self) -> bool {
        self.at >= self.bytes.len()
    }
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in bytes.chunks(5552) {
        for &x in chunk {
            a += u32::from(x);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

/// xdelta3's LZMA secondary compression: one .xz stream per section kind (data, instructions, addresses) runs on
/// through every window, flushed but never finished at each window's end (no end marker, index or footer). Each
/// compressed section is its uncompressed size, then the stream's next bytes; the first also carries the .xz
/// stream and block headers. The LZMA2 chunks so far are decoded again each time, with an end marker added, and
/// the new part is this section (patches are small, so this stays quick).
#[derive(Default)]
struct Secondary {
    chunks: [Vec<u8>; 3],
    produced: [usize; 3],
}

impl Secondary {
    fn unpack<'a>(&mut self, kind: usize, section: &'a [u8], compressed: bool) -> Result<std::borrow::Cow<'a, [u8]>, String> {
        if !compressed {
            return Ok(std::borrow::Cow::Borrowed(section));
        }
        let mut r = Reader { bytes: section, at: 0 };
        let size = r.size()?;
        let mut rest = &section[r.at..];
        if self.chunks[kind].is_empty() {
            if rest.len() < 13 || !rest.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0]) {
                return Err("the patch is damaged (a compressed part is not LZMA)".into());
            }
            let block_header = (usize::from(rest[12]) + 1) * 4;
            rest = rest.get(12 + block_header..).ok_or_else(short)?;
        }
        let stream = &mut self.chunks[kind];
        stream.extend_from_slice(rest);
        stream.push(0);
        let mut out = Vec::with_capacity(self.produced[kind] + size);
        let decoded = lzma_rs::lzma2_decompress(&mut stream.as_slice(), &mut out);
        stream.pop();
        decoded.map_err(|e| format!("the patch is damaged (LZMA: {e})"))?;
        let start = self.produced[kind];
        if out.len() != start + size {
            return Err("the patch is damaged (a compressed part has the wrong size)".into());
        }
        self.produced[kind] = out.len();
        Ok(std::borrow::Cow::Owned(out.split_off(start)))
    }
}

fn vcdiff(source: &[u8], p: &[u8]) -> Result<Vec<u8>, String> {
    let mut r = Reader { bytes: p, at: 4 };
    let header = r.byte()?;
    // xdelta3's secondary compressors: 2 = LZMA (its default). DJW (1) and FGK (16) are its own and rare.
    let secondary = if header & 1 != 0 { Some(r.byte()?) } else { None };
    if secondary.is_some_and(|id| id != 2) {
        return Err("this xdelta patch uses DJW or FGK compression, which MKDSrust cannot read. Make it again with xdelta3 -S lzma or -S none, or use a BPS patch".into());
    }
    if header & 2 != 0 {
        return Err("this xdelta patch uses its own code table, which MKDSrust cannot read".into());
    }
    if header & 4 != 0 {
        let n = r.size()?;
        r.take(n)?;
    }
    let table = code_table();
    let mut lz = Secondary::default();
    let mut out: Vec<u8> = Vec::new();
    while !r.done() {
        let win = r.byte()?;
        let (segment, segment_from_target) = if win & 3 != 0 {
            let len = r.size()?;
            let pos = r.size()?;
            (Some((pos, len)), win & 2 != 0)
        } else {
            (None, false)
        };
        let _delta_len = r.size()?;
        let target_len = r.size()?;
        let compressed = r.byte()?;
        if compressed & !7 != 0 || (compressed != 0 && secondary.is_none()) {
            return Err("the patch is damaged (unknown section flags)".into());
        }
        let data_len = r.size()?;
        let inst_len = r.size()?;
        let addr_len = r.size()?;
        let checksum = if win & 4 != 0 { Some(u32::from_be_bytes(r.take(4)?.try_into().unwrap())) } else { None };
        let (data, inst, addr) = (r.take(data_len)?, r.take(inst_len)?, r.take(addr_len)?);
        let data = lz.unpack(0, data, compressed & 1 != 0)?;
        let inst = lz.unpack(1, inst, compressed & 2 != 0)?;
        let addr = lz.unpack(2, addr, compressed & 4 != 0)?;
        let mut data = Reader { bytes: &data, at: 0 };
        let mut inst = Reader { bytes: &inst, at: 0 };
        let mut addr = Reader { bytes: &addr, at: 0 };
        let seg: &[u8] = match segment {
            Some((pos, len)) => {
                let from: &[u8] = if segment_from_target { &out } else { source };
                from.get(pos..pos.checked_add(len).ok_or_else(short)?).ok_or("this patch is for a different version of the game")?
            }
            None => &[],
        };
        let seg = seg.to_vec();
        let mut window: Vec<u8> = Vec::with_capacity(target_len);
        let (mut near, mut near_next, mut same) = ([0usize; 4], 0usize, vec![0usize; 3 * 256]);
        while !inst.done() {
            let code = inst.byte()?;
            for i in table[code as usize] {
                if i.kind == 0 {
                    continue;
                }
                let size = if i.size == 0 { inst.size()? } else { usize::from(i.size) };
                match i.kind {
                    1 => window.extend_from_slice(data.take(size)?),
                    2 => {
                        let b = data.byte()?;
                        window.resize(window.len() + size, b);
                    }
                    _ => {
                        let here = seg.len() + window.len();
                        let a = match i.mode {
                            0 => addr.size()?,
                            1 => here.checked_sub(addr.size()?).ok_or_else(short)?,
                            m @ 2..=5 => near[usize::from(m - 2)] + addr.size()?,
                            m => same[usize::from(m - 6) * 256 + usize::from(addr.byte()?)],
                        };
                        near[near_next] = a;
                        near_next = (near_next + 1) % 4;
                        same[a % (3 * 256)] = a;
                        for k in 0..size {
                            let at = a + k;
                            let b = if at < seg.len() {
                                seg[at]
                            } else {
                                *window.get(at - seg.len()).ok_or_else(short)?
                            };
                            window.push(b);
                        }
                    }
                }
            }
        }
        if window.len() != target_len {
            return Err("the patch is damaged (a part has the wrong size)".into());
        }
        if checksum.is_some_and(|c| c != adler32(&window)) {
            return Err("the patched game does not match what the patch expects (is it for this version of the game?)".into());
        }
        out.extend_from_slice(&window);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ips_records_rle_and_growth() {
        let src = b"hello world".to_vec();
        let mut p = b"PATCH".to_vec();
        p.extend_from_slice(&[0, 0, 0, 0, 5]);
        p.extend_from_slice(b"HELLO");
        p.extend_from_slice(&[0, 0, 12, 0, 0, 0, 3, b'!']);
        p.extend_from_slice(b"EOF");
        assert_eq!(apply(&src, &p).unwrap(), b"HELLO world\0!!!");
    }

    #[test]
    fn crc32_matches_the_standard() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    fn bps_number(mut n: u64, out: &mut Vec<u8>) {
        loop {
            let x = (n & 0x7F) as u8;
            n >>= 7;
            if n == 0 {
                out.push(0x80 | x);
                return;
            }
            out.push(x);
            n -= 1;
        }
    }

    #[test]
    fn bps_every_action() {
        let src = b"ABCDEFGH".to_vec();
        let target = b"ABCxyEFxyAB".to_vec();
        let mut p = b"BPS1".to_vec();
        for n in [8, target.len() as u64, 0] {
            bps_number(n, &mut p);
        }
        bps_number((3 - 1) << 2, &mut p); // SourceRead ABC
        bps_number(((2 - 1) << 2) | 1, &mut p); // TargetRead xy
        p.extend_from_slice(b"xy");
        bps_number(((2 - 1) << 2) | 2, &mut p); // SourceCopy EF from +4
        bps_number(4 << 1, &mut p);
        bps_number(((2 - 1) << 2) | 3, &mut p); // TargetCopy xy from 3
        bps_number(3 << 1, &mut p);
        bps_number(((2 - 1) << 2) | 2, &mut p); // SourceCopy AB: back from 6 to 0
        bps_number((6 << 1) | 1, &mut p);
        p.extend_from_slice(&crc32(&src).to_le_bytes());
        p.extend_from_slice(&crc32(&target).to_le_bytes());
        let c = crc32(&p);
        p.extend_from_slice(&c.to_le_bytes());
        assert_eq!(apply(&src, &p).unwrap(), target);
        assert!(apply(b"ABCDEFGX", &p).is_err(), "another source is refused");
    }

    fn vint(mut n: u64, out: &mut Vec<u8>) {
        let mut digits = vec![(n & 0x7F) as u8];
        n >>= 7;
        while n > 0 {
            digits.push(0x80 | (n & 0x7F) as u8);
            n >>= 7;
        }
        out.extend(digits.iter().rev());
    }

    #[test]
    fn vcdiff_window_with_source_copy_add_run_and_checksum() {
        let src = b"0123456789abcdef".to_vec();
        let target = b"456789XYZZZZ4567".to_vec();
        // COPY 6 from source 4 (mode 0), ADD 3 "XYZ", RUN 3 'Z', COPY 4 from source 4 (near cache slot 0 + 0).
        let mut inst = Vec::new();
        inst.push(19 + 3); // COPY size 6, mode 0
        inst.push(1 + 3); // ADD size 3
        inst.push(0); // RUN, size follows
        vint(3, &mut inst);
        inst.push(19 + 2 * 16 + 1); // COPY size 4, mode 2 (near[0])
        let data = b"XYZZ".to_vec();
        let mut addr = Vec::new();
        vint(4, &mut addr);
        vint(0, &mut addr);
        let mut p = vec![0xD6, 0xC3, 0xC4, 0x00, 0x00];
        p.push(1 | 4); // VCD_SOURCE, xdelta checksum
        vint(src.len() as u64, &mut p);
        vint(0, &mut p);
        let mut enc = Vec::new();
        vint(target.len() as u64, &mut enc);
        enc.push(0);
        vint(data.len() as u64, &mut enc);
        vint(inst.len() as u64, &mut enc);
        vint(addr.len() as u64, &mut enc);
        enc.extend_from_slice(&adler32(&target).to_be_bytes());
        enc.extend_from_slice(&data);
        enc.extend_from_slice(&inst);
        enc.extend_from_slice(&addr);
        vint(enc.len() as u64, &mut p);
        p.extend_from_slice(&enc);
        assert_eq!(format(&p), Some(Format::Vcdiff));
        assert_eq!(apply(&src, &p).unwrap(), target);
        assert!(apply(b"0123XXXXXXabcdef", &p).is_err(), "the checksum catches another source");
    }

    #[test]
    fn code_table_matches_rfc_3284() {
        let t = code_table();
        assert_eq!((t[18][0].kind, t[18][0].size), (1, 17));
        assert_eq!((t[162][0].kind, t[162][0].size, t[162][0].mode), (3, 18, 8));
        assert_eq!((t[163][0].size, t[163][1].size, t[163][1].mode), (1, 4, 0));
        assert_eq!((t[247][0].kind, t[247][0].size, t[247][1].kind), (3, 4, 1));
        assert_eq!(t[255][0].mode, 8);
    }

    /// Real xdelta3 patches (`MKDS_XDELTA_TEST_DIR`: source.bin, target.bin, patch.xdelta made with -S none and
    /// def.xdelta with xdelta3's defaults, LZMA).
    #[test]
    fn real_xdelta3_patches_when_available() {
        let Ok(dir) = std::env::var("MKDS_XDELTA_TEST_DIR") else { return };
        let dir = std::path::Path::new(&dir);
        let src = std::fs::read(dir.join("source.bin")).unwrap();
        let target = std::fs::read(dir.join("target.bin")).unwrap();
        for name in ["patch.xdelta", "def.xdelta"] {
            let patch = std::fs::read(dir.join(name)).unwrap();
            assert_eq!(apply(&src, &patch).unwrap(), target, "{name}");
        }
    }
}
