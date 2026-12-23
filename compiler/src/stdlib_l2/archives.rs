//! Deflate, gzip, zlib, zstd, tar and zip.

use super::*;

// ============================================================================
// compress.* (DEFLATE RFC 1951, zlib RFC 1950, gzip RFC 1952, tar, zip, zstd)
// ============================================================================

pub(super) fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

pub(super) struct BitWriter {
    pub(super) out: Vec<u8>,
    pub(super) bitbuf: u32,
    pub(super) bitcnt: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self { out: Vec::new(), bitbuf: 0, bitcnt: 0 }
    }
    fn write_bits(&mut self, val: u32, nbits: u8) {
        self.bitbuf |= val << self.bitcnt;
        self.bitcnt += nbits;
        while self.bitcnt >= 8 {
            self.out.push((self.bitbuf & 0xff) as u8);
            self.bitbuf >>= 8;
            self.bitcnt -= 8;
        }
    }
    fn write_rev(&mut self, code: u16, len: u8) {
        let mut r = 0u32;
        for i in 0..len {
            if (code >> (len - 1 - i)) & 1 != 0 {
                r |= 1 << i;
            }
        }
        self.write_bits(r, len);
    }
    fn finish(mut self) -> Vec<u8> {
        if self.bitcnt > 0 {
            self.out.push((self.bitbuf & 0xff) as u8);
        }
        self.out
    }
}

pub(super) fn fixed_lit_code(sym: u16) -> (u16, u8) {
    if sym <= 143 {
        (0x030 + sym, 8)
    } else if sym <= 255 {
        (0x190 + (sym - 144), 9)
    } else if sym <= 279 {
        (sym - 256, 7)
    } else {
        (0x0c0 + (sym - 280), 8)
    }
}

pub(crate) fn deflate_compress(data: &[u8]) -> Vec<u8> {
    // Valid RFC 1951 fixed-Huffman LZ77 DEFLATE stream.
    const LEN_BASE: [u16; 29] = [
        3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258,
    ];
    const LEN_EX: [u8; 29] = [
        0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0,
    ];
    const DIST_BASE: [u16; 30] = [
        1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,
        1025,1537,2049,3073,4097,6145,8193,12289,16385,24577,
    ];
    const DIST_EX: [u8; 30] = [
        0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13,
    ];
    let mut bw = BitWriter::new();
    bw.write_bits(1, 1); // BFINAL = 1
    bw.write_bits(1, 2); // BTYPE = 01 (fixed Huffman)
    let mut i = 0usize;
    let mut head = vec![usize::MAX; 4096];
    let mut prev = vec![usize::MAX; data.len().clamp(1, 32768)];
    while i < data.len() {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if i + 3 <= data.len() {
            let h = (((data[i] as usize) * 2654435761)
                ^ ((data[i + 1] as usize) * 2246822519)
                ^ (data[i + 2] as usize))
                & 4095;
            let mut cur = head[h];
            head[h] = i;
            if i < data.len() {
                prev[i & 32767] = cur;
            }
            let mut steps = 0;
            while cur != usize::MAX && i > cur && i - cur <= 32768 && steps < 32 {
                let mut mlen = 0;
                let max_l = (data.len() - i).min(258);
                while mlen < max_l && data[cur + mlen] == data[i + mlen] {
                    mlen += 1;
                }
                if mlen >= 3 && mlen > best_len {
                    best_len = mlen;
                    best_dist = i - cur;
                    if best_len == 258 {
                        break;
                    }
                }
                let nxt = prev[cur & 32767];
                if nxt >= cur {
                    break;
                }
                cur = nxt;
                steps += 1;
            }
        }
        if best_len >= 3 {
            let li = LEN_BASE
                .iter()
                .rposition(|&b| b as usize <= best_len)
                .unwrap_or(0);
            let (lc, ll) = fixed_lit_code(257 + li as u16);
            bw.write_rev(lc, ll);
            if LEN_EX[li] > 0 {
                bw.write_bits((best_len - LEN_BASE[li] as usize) as u32, LEN_EX[li]);
            }
            let di = DIST_BASE
                .iter()
                .rposition(|&b| b as usize <= best_dist)
                .unwrap_or(0);
            bw.write_rev(di as u16, 5);
            if DIST_EX[di] > 0 {
                bw.write_bits((best_dist - DIST_BASE[di] as usize) as u32, DIST_EX[di]);
            }
            for k in 1..best_len {
                if i + k + 3 <= data.len() {
                    let h = (((data[i + k] as usize) * 2654435761)
                        ^ ((data[i + k + 1] as usize) * 2246822519)
                        ^ (data[i + k + 2] as usize))
                        & 4095;
                    prev[(i + k) & 32767] = head[h];
                    head[h] = i + k;
                }
            }
            i += best_len;
        } else {
            let (lc, ll) = fixed_lit_code(data[i] as u16);
            bw.write_rev(lc, ll);
            i += 1;
        }
    }
    let (ec, el) = fixed_lit_code(256);
    bw.write_rev(ec, el);
    bw.finish()
}

pub(super) struct Huff {
    pub(super) counts: [u16; 16],
    pub(super) syms: Vec<u16>,
}

impl Huff {
    fn from_lens(lens: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &l in lens {
            if (l as usize) < 16 {
                counts[l as usize] += 1;
            }
        }
        counts[0] = 0;
        let mut offs = [0u16; 16];
        for bits in 1..15 {
            offs[bits + 1] = offs[bits] + counts[bits];
        }
        let mut syms = vec![0u16; lens.len()];
        for (sym, &l) in lens.iter().enumerate() {
            if l != 0 {
                let idx = offs[l as usize] as usize;
                if idx >= syms.len() {
                    return Err("compress.inflate: invalid huffman table".into());
                }
                syms[idx] = sym as u16;
                offs[l as usize] += 1;
            }
        }
        Ok(Self { counts, syms })
    }

    fn decode(&self, br: &mut BitReader) -> Result<u16, String> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..=15 {
            code |= br.bit()? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return Ok(self.syms[(index + (code - first)) as usize]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("compress.inflate: invalid huffman code".into())
    }
}

pub(super) struct BitReader<'a> {
    pub(super) data: &'a [u8],
    pub(super) pos: usize,
    pub(super) bitbuf: u32,
    pub(super) bitcnt: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, bitbuf: 0, bitcnt: 0 }
    }
    fn bits(&mut self, n: u8) -> Result<u32, String> {
        while self.bitcnt < n {
            if self.pos >= self.data.len() {
                return Err("compress.inflate: unexpected EOF".into());
            }
            self.bitbuf |= (self.data[self.pos] as u32) << self.bitcnt;
            self.pos += 1;
            self.bitcnt += 8;
        }
        let v = self.bitbuf & ((1u32 << n) - 1);
        self.bitbuf >>= n;
        self.bitcnt -= n;
        Ok(v)
    }
    fn bit(&mut self) -> Result<u32, String> {
        self.bits(1)
    }
    fn align(&mut self) {
        let drop = self.bitcnt & 7;
        self.bitbuf >>= drop;
        self.bitcnt -= drop;
    }
    fn read_byte_aligned(&mut self) -> Result<u8, String> {
        self.align();
        if self.bitcnt >= 8 {
            let b = (self.bitbuf & 0xff) as u8;
            self.bitbuf >>= 8;
            self.bitcnt -= 8;
            Ok(b)
        } else if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            Ok(b)
        } else {
            Err("compress.inflate: unexpected EOF".into())
        }
    }
}

/// Stops unpacking when `size` goes over the largest size the caller takes.
fn check_size(size: usize, max: usize) -> Result<(), String> {
    if size > max {
        return Err("compress: the data unpacks to more than max_bytes".into());
    }
    Ok(())
}

pub(crate) fn deflate_decompress(data: &[u8], max: usize) -> Result<Vec<u8>, String> {
    const LEN_BASE: [u16; 29] = [
        3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,51,59,67,83,99,115,131,163,195,227,258,
    ];
    const LEN_EX: [u8; 29] = [
        0,0,0,0,0,0,0,0,1,1,1,1,2,2,2,2,3,3,3,3,4,4,4,4,5,5,5,5,0,
    ];
    const DIST_BASE: [u16; 30] = [
        1,2,3,4,5,7,9,13,17,25,33,49,65,97,129,193,257,385,513,769,
        1025,1537,2049,3073,4097,6145,8193,12289,16385,24577,
    ];
    const DIST_EX: [u8; 30] = [
        0,0,0,0,1,1,2,2,3,3,4,4,5,5,6,6,7,7,8,8,9,9,10,10,11,11,12,12,13,13,
    ];
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut br = BitReader::new(data);
    let mut out = Vec::new();
    loop {
        let bfinal = br.bit()?;
        let btype = br.bits(2)?;
        if btype == 0 {
            let l0 = br.read_byte_aligned()? as u16;
            let l1 = br.read_byte_aligned()? as u16;
            let nl0 = br.read_byte_aligned()? as u16;
            let nl1 = br.read_byte_aligned()? as u16;
            let len = l0 | (l1 << 8);
            let nlen = nl0 | (nl1 << 8);
            if len != !nlen {
                return Err("compress.inflate: stored block length mismatch".into());
            }
            if br.pos + usize::from(len) <= data.len() {
                check_size(out.len() + usize::from(len), max)?;
            }
            for _ in 0..len {
                out.push(br.read_byte_aligned()?);
            }
        } else if btype == 1 || btype == 2 {
            let (lit_h, dist_h) = if btype == 1 {
                let mut ll = vec![8u8; 288];
                ll[144..256].fill(9);
                ll[256..280].fill(7);
                let dl = vec![5u8; 32];
                (Huff::from_lens(&ll)?, Huff::from_lens(&dl)?)
            } else {
                let hlit = br.bits(5)? as usize + 257;
                let hdist = br.bits(5)? as usize + 1;
                let hclen = br.bits(4)? as usize + 4;
                let mut cl_lens = [0u8; 19];
                for i in 0..hclen {
                    cl_lens[CL_ORDER[i]] = br.bits(3)? as u8;
                }
                let cl_h = Huff::from_lens(&cl_lens)?;
                let mut all_lens = Vec::with_capacity(hlit + hdist);
                while all_lens.len() < hlit + hdist {
                    let s = cl_h.decode(&mut br)?;
                    if s < 16 {
                        all_lens.push(s as u8);
                    } else if s == 16 {
                        let prev = *all_lens.last().ok_or("compress.inflate: bad repeat")?;
                        let rep = br.bits(2)? as usize + 3;
                        for _ in 0..rep {
                            all_lens.push(prev);
                        }
                    } else {
                        let rep = if s == 17 {
                            br.bits(3)? as usize + 3
                        } else {
                            br.bits(7)? as usize + 11
                        };
                        all_lens.resize(all_lens.len() + rep, 0);
                    }
                }
                (
                    Huff::from_lens(&all_lens[..hlit])?,
                    Huff::from_lens(&all_lens[hlit..hlit + hdist])?,
                )
            };
            loop {
                let sym = lit_h.decode(&mut br)?;
                if sym < 256 {
                    check_size(out.len() + 1, max)?;
                    out.push(sym as u8);
                } else if sym == 256 {
                    break;
                } else {
                    let li = (sym - 257) as usize;
                    if li >= LEN_BASE.len() {
                        return Err("compress.inflate: bad length symbol".into());
                    }
                    let mlen = LEN_BASE[li] as usize + br.bits(LEN_EX[li])? as usize;
                    let di = dist_h.decode(&mut br)? as usize;
                    if di >= DIST_BASE.len() {
                        return Err("compress.inflate: bad distance symbol".into());
                    }
                    let dist = DIST_BASE[di] as usize + br.bits(DIST_EX[di])? as usize;
                    if dist > out.len() || dist == 0 {
                        return Err("compress.inflate: invalid backreference distance".into());
                    }
                    check_size(out.len() + mlen, max)?;
                    for _ in 0..mlen {
                        let b = out[out.len() - dist];
                        out.push(b);
                    }
                }
            }
        } else {
            return Err("compress.inflate: reserved block type".into());
        }
        if bfinal == 1 {
            break;
        }
    }
    Ok(out)
}

pub(crate) fn gzip_compress(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff];
    out.extend_from_slice(&deflate_compress(data));
    out.extend_from_slice(&crc32_bytes(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

pub(crate) fn gzip_decompress(gz: &[u8], max: usize) -> Result<Vec<u8>, String> {
    if gz.len() < 18 || gz[0] != 0x1f || gz[1] != 0x8b || gz[2] != 8 {
        return Err("compress.gunzip: invalid gzip header".into());
    }
    let flg = gz[3];
    let mut pos = 10usize;
    if flg & 0x04 != 0 {
        if pos + 2 > gz.len() { return Err("compress.gunzip: truncated extra".into()); }
        let xlen = u16::from_le_bytes([gz[pos], gz[pos + 1]]) as usize;
        pos += 2 + xlen;
    }
    if flg & 0x08 != 0 {
        while pos < gz.len() && gz[pos] != 0 { pos += 1; }
        pos += 1;
    }
    if flg & 0x10 != 0 {
        while pos < gz.len() && gz[pos] != 0 { pos += 1; }
        pos += 1;
    }
    if flg & 0x02 != 0 {
        pos += 2;
    }
    if pos + 8 > gz.len() {
        return Err("compress.gunzip: truncated".into());
    }
    let raw = deflate_decompress(&gz[pos..gz.len() - 8], max)?;
    let crc = u32::from_le_bytes(gz[gz.len() - 8..gz.len() - 4].try_into().unwrap());
    if crc32_bytes(&raw) != crc {
        return Err("compress.gunzip: CRC32 mismatch".into());
    }
    Ok(raw)
}

pub(crate) fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x9c];
    out.extend_from_slice(&deflate_compress(data));
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

pub(crate) fn zlib_decompress(z: &[u8], max: usize) -> Result<Vec<u8>, String> {
    if z.len() < 6 || (z[0] & 0x0f) != 8 {
        return Err("compress.zlib_decompress: invalid zlib header".into());
    }
    let mut pos = 2usize;
    if z[1] & 0x20 != 0 {
        pos += 4;
    }
    if pos + 4 > z.len() {
        return Err("compress.zlib_decompress: truncated".into());
    }
    let raw = deflate_decompress(&z[pos..z.len() - 4], max)?;
    let ad = u32::from_be_bytes(z[z.len() - 4..].try_into().unwrap());
    if adler32(&raw) != ad {
        return Err("compress.zlib_decompress: Adler-32 mismatch".into());
    }
    Ok(raw)
}

pub(crate) fn tar_pack(entries: &Value) -> Result<Value, String> {
    let Value::Map(m) = entries else {
        return Err("compress.tar_pack: expected map<str, str|bytes>".into());
    };
    let mut out = Vec::new();
    for (k, v) in m.borrow().iter() {
        let name = as_str(k);
        let payload = val_bytes(v, "compress.tar_pack")?;
        let mut hdr = [0u8; 512];
        let nb = name.as_bytes();
        let nlen = nb.len().min(99);
        hdr[..nlen].copy_from_slice(&nb[..nlen]);
        hdr[100..108].copy_from_slice(b"0000644\0");
        hdr[108..116].copy_from_slice(b"0000000\0");
        hdr[116..124].copy_from_slice(b"0000000\0");
        let sz_s = format!("{:011o}\0", payload.len());
        hdr[124..136].copy_from_slice(sz_s.as_bytes());
        hdr[136..148].copy_from_slice(b"00000000000\0");
        hdr[148..156].copy_from_slice(b"        ");
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let csum: u32 = hdr.iter().map(|&b| b as u32).sum();
        let cs_s = format!("{:06o}\0 ", csum);
        hdr[148..156].copy_from_slice(cs_s.as_bytes());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(&payload);
        let rem = payload.len() % 512;
        if rem != 0 {
            out.resize(out.len() + (512 - rem), 0);
        }
    }
    out.resize(out.len() + 1024, 0);
    Ok(bytes_to_list(&out))
}

pub(crate) fn tar_unpack(data: &[u8]) -> Result<Value, String> {
    let mut m = LumenMap::default();
    let mut pos = 0usize;
    while pos + 512 <= data.len() {
        let hdr = &data[pos..pos + 512];
        pos += 512;
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let nend = hdr[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = &hdr[..nend];
        // Octal digits, with spaces or zero bytes around them.
        let field = &hdr[124..136];
        let start = field.iter().position(|&b| b != b' ').unwrap_or(12);
        let end = start + field[start..].iter().take_while(|b| (b'0'..=b'7').contains(b)).count();
        if !field[end..].iter().all(|b| matches!(b, b' ' | 0)) {
            return Err("compress.tar_unpack: the size of an entry is not an octal number".into());
        }
        let sz = field[start..end].iter().fold(0, |n, d| n * 8 + usize::from(d - b'0'));
        if sz > data.len() - pos {
            return Err("compress.tar_unpack: truncated entry".into());
        }
        m.set(str_val(name), bytes_to_list(&data[pos..pos + sz]));
        let blocks = sz.div_ceil(512) * 512;
        pos += blocks;
    }
    Ok(Value::new_map(m))
}

pub(crate) fn zip_pack(entries: &Value) -> Result<Value, String> {
    let Value::Map(m) = entries else {
        return Err("compress.zip_pack: expected map<str, str|bytes>".into());
    };
    let mut out = Vec::new();
    let mut cd = Vec::new();
    let mut count = 0u16;
    for (k, v) in m.borrow().iter() {
        let name = as_str(k);
        let nb = name.as_bytes();
        let raw = val_bytes(v, "compress.zip_pack")?;
        let comp = deflate_compress(&raw);
        let crc = crc32_bytes(&raw);
        let lhoff = out.len() as u32;
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes()); // DEFLATE
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(nb);
        out.extend_from_slice(&comp);

        cd.extend_from_slice(&0x02014b50u32.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&8u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&lhoff.to_le_bytes());
        cd.extend_from_slice(nb);
        count += 1;
    }
    let cd_off = out.len() as u32;
    let cd_sz = cd.len() as u32;
    out.extend_from_slice(&cd);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_sz.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(bytes_to_list(&out))
}

pub(crate) fn zip_unpack(data: &[u8], mut max: usize) -> Result<Value, String> {
    let mut m = LumenMap::default();
    let mut pos = 0usize;
    while pos + 30 <= data.len() {
        let sig = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
        if sig != 0x04034b50 {
            break;
        }
        let method = u16::from_le_bytes(data[pos + 8..pos + 10].try_into().unwrap());
        let crc = u32::from_le_bytes(data[pos + 14..pos + 18].try_into().unwrap());
        let csz = u32::from_le_bytes(data[pos + 18..pos + 22].try_into().unwrap()) as usize;
        let _usz = u32::from_le_bytes(data[pos + 22..pos + 26].try_into().unwrap()) as usize;
        let nlen = u16::from_le_bytes(data[pos + 26..pos + 28].try_into().unwrap()) as usize;
        let elen = u16::from_le_bytes(data[pos + 28..pos + 30].try_into().unwrap()) as usize;
        pos += 30;
        if pos + nlen + elen + csz > data.len() {
            return Err("compress.zip_unpack: truncated local file".into());
        }
        let name = &data[pos..pos + nlen];
        pos += nlen + elen;
        let payload = &data[pos..pos + csz];
        pos += csz;
        let raw = match method {
            0 => {
                check_size(csz, max)?;
                payload.to_vec()
            }
            8 => deflate_decompress(payload, max)?,
            _ => return Err(format!("compress.zip_unpack: unsupported method {method}")),
        };
        max -= raw.len(); // what the other files may take
        if crc32_bytes(&raw) != crc {
            return Err("compress.zip_unpack: CRC32 mismatch".into());
        }
        m.set(str_val(name), bytes_to_list(&raw));
    }
    Ok(Value::new_map(m))
}

pub(crate) fn zstd_compress(data: &[u8]) -> Vec<u8> {
    // Valid RFC 8878 Zstandard frame using raw/RLE blocks (single-pass compatible with standard zstd decoders).
    let mut out = vec![0x28, 0xb5, 0x2f, 0xfd, 0x20, (data.len() & 0xff) as u8];
    let _ = out.pop();
    // Single-segment flag = 0x20 requires 1-byte FCS when len < 256, simpler: 0x00 descriptor + window byte 0x00.
    out.clear();
    out.extend_from_slice(&[0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x00]);
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00]);
        return out;
    }
    let mut off = 0usize;
    while off < data.len() {
        let chunk = (data.len() - off).min(131071);
        let last = if off + chunk == data.len() { 1u32 } else { 0u32 };
        let hdr = last | ((chunk as u32) << 3);
        out.push((hdr & 0xff) as u8);
        out.push(((hdr >> 8) & 0xff) as u8);
        out.push(((hdr >> 16) & 0xff) as u8);
        out.extend_from_slice(&data[off..off + chunk]);
        off += chunk;
    }
    out
}

pub(crate) fn zstd_decompress(src: &[u8], max: usize) -> Result<Vec<u8>, String> {
    if src.len() < 9 || src[0..4] != [0x28, 0xb5, 0x2f, 0xfd] {
        return Err("compress.zstd_decompress: invalid zstd magic".into());
    }
    let fhd = src[4];
    let mut pos = 5usize;
    if (fhd & 0x20) == 0 {
        pos += 1; // window descriptor
    }
    let dict_flag = fhd & 3;
    pos += match dict_flag {
        1 => 1,
        2 => 2,
        3 => 4,
        _ => 0,
    };
    let fcs_flag = (fhd >> 6) & 3;
    pos += match fcs_flag {
        0 => if (fhd & 0x20) != 0 { 1 } else { 0 },
        1 => 2,
        2 => 4,
        _ => 8,
    };
    let mut out = Vec::new();
    while pos + 3 <= src.len() {
        let hdr = (src[pos] as u32) | ((src[pos + 1] as u32) << 8) | ((src[pos + 2] as u32) << 16);
        pos += 3;
        let last = hdr & 1;
        let btype = (hdr >> 1) & 3;
        let bsz = (hdr >> 3) as usize;
        match btype {
            0 => {
                if pos + bsz > src.len() { return Err("compress.zstd_decompress: truncated raw block".into()); }
                check_size(out.len() + bsz, max)?;
                out.extend_from_slice(&src[pos..pos + bsz]);
                pos += bsz;
            }
            1 => {
                if pos >= src.len() { return Err("compress.zstd_decompress: truncated rle block".into()); }
                let b = src[pos];
                pos += 1;
                check_size(out.len() + bsz, max)?;
                out.resize(out.len() + bsz, b);
            }
            _ => return Err("compress.zstd_decompress: compressed blocks are not supported".into()),
        }
        if last == 1 {
            break;
        }
    }
    Ok(out)
}
