//! tar and zip archives of `compress`. The runtime has the same functions in
//! `lumen_rt/tar_zip.c`.

use super::*;

fn le16(d: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([d[at], d[at + 1]]))
}
fn le32(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]])
}

const TAR: usize = 512;

/// The header of one entry. `name` is cut to the field; a longer one is in a
/// record in front of it.
fn tar_header(out: &mut Vec<u8>, name: &[u8], size: usize, kind: u8) {
    let mut hdr = [0u8; TAR];
    let n = name.len().min(100);
    hdr[..n].copy_from_slice(&name[..n]);
    hdr[100..108].copy_from_slice(b"0000644\0");
    hdr[108..116].copy_from_slice(b"0000000\0");
    hdr[116..124].copy_from_slice(b"0000000\0");
    hdr[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
    hdr[136..148].copy_from_slice(b"00000000000\0");
    hdr[148..156].copy_from_slice(b"        ");
    hdr[156] = kind;
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");
    let sum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
    hdr[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    out.extend_from_slice(&hdr);
}

fn tar_data(out: &mut Vec<u8>, data: &[u8]) {
    out.extend_from_slice(data);
    out.resize(out.len().div_ceil(TAR) * TAR, 0);
}

/// `<length> path=<name>\n`, where the length counts its own digits too.
fn pax_path(name: &[u8]) -> Vec<u8> {
    let rest = name.len() + " path=\n".len();
    let mut len = rest + 1;
    while len != rest + len.to_string().len() {
        len = rest + len.to_string().len();
    }
    [format!("{len} path=").as_bytes(), name, b"\n"].concat()
}

pub(crate) fn tar_pack(entries: &Value) -> Result<Value, String> {
    let Value::Map(m) = entries else {
        return Err("compress.tar_pack: expected map<str, str|bytes>".into());
    };
    let mut out = Vec::new();
    for (k, v) in m.borrow().iter() {
        let name = text_of(k)?;
        let name = name.as_bytes();
        let data = val_bytes(v, "compress.tar_pack")?;
        if data.len() >= 1 << 33 {
            return Err("compress.tar_pack: a file has 8 GB or more".into());
        }
        if name.len() > 100 {
            let record = pax_path(name);
            tar_header(&mut out, b"PaxHeader", record.len(), b'x');
            tar_data(&mut out, &record);
        }
        tar_header(&mut out, name, data.len(), b'0');
        tar_data(&mut out, &data);
    }
    out.resize(out.len() + 2 * TAR, 0);
    Ok(bytes_to_list(&out))
}

/// Octal digits, with spaces or zero bytes around them.
fn tar_number(field: &[u8]) -> Option<usize> {
    let start = field.iter().position(|&b| b != b' ').unwrap_or(field.len());
    let digits = field[start..].iter().take_while(|b| (b'0'..=b'7').contains(b)).count();
    let (digits, rest) = field[start..].split_at(digits);
    rest.iter()
        .all(|b| matches!(b, b' ' | 0))
        .then(|| digits.iter().fold(0, |n, d| n * 8 + usize::from(d - b'0')))
}

fn until_zero(field: &[u8]) -> &[u8] {
    &field[..field.iter().position(|&b| b == 0).unwrap_or(field.len())]
}

/// Reads the records `<length> <key>=<value>\n` that describe the next entry.
fn pax_records(mut data: &[u8], next: &mut TarNext) -> Option<()> {
    while !data.is_empty() {
        let digits = data.iter().take_while(|b| b.is_ascii_digit()).count();
        let len: usize = std::str::from_utf8(&data[..digits]).ok()?.parse().ok()?;
        if len > data.len() || len < digits + 3 || data[digits] != b' ' || data[len - 1] != b'\n' {
            return None;
        }
        let record = &data[digits + 1..len - 1];
        let (key, value) = record.split_at(record.iter().position(|&b| b == b'=')?);
        let value = &value[1..];
        match key {
            b"path" => next.name = Some(value.to_vec()),
            b"linkpath" => next.link = Some(value.to_vec()),
            b"size" => next.size = Some(std::str::from_utf8(value).ok()?.parse().ok()?),
            _ => {}
        }
        data = &data[len..];
    }
    Some(())
}

/// What the records in front of an entry say about it.
#[derive(Default)]
struct TarNext {
    name: Option<Vec<u8>>,
    link: Option<Vec<u8>>,
    size: Option<usize>,
}

pub(crate) fn tar_unpack(data: &[u8]) -> Result<Value, String> {
    let cut = || "compress.tar_unpack: not a tar archive, or cut off".to_string();
    let damaged = || "compress.tar_unpack: a header is damaged".to_string();
    let mut m = LumenMap::default();
    let mut next = TarNext::default();
    let mut pos = 0usize;
    loop {
        let hdr = data.get(pos..pos + TAR).ok_or_else(cut)?;
        pos += TAR;
        if hdr.iter().all(|&b| b == 0) {
            return Ok(Value::new_map(m));
        }
        // The sum is made with spaces in its own field.
        let sum: usize = hdr.iter().map(|&b| usize::from(b)).sum();
        let own: usize = hdr[148..156].iter().map(|&b| usize::from(b)).sum();
        if tar_number(&hdr[148..156]) != Some(sum - own + 8 * usize::from(b' ')) {
            return Err(if pos == TAR { cut() } else { damaged() });
        }
        let size = tar_number(&hdr[124..136])
            .ok_or("compress.tar_unpack: the size of an entry is not an octal number")?;
        let kind = hdr[156];
        let described = matches!(kind, b'x' | b'g' | b'L' | b'K');
        let size = if described { size } else { next.size.unwrap_or(size) };
        if size > data.len() - pos {
            return Err(cut());
        }
        let body = &data[pos..pos + size];
        pos = (pos + size.div_ceil(TAR) * TAR).min(data.len());
        match kind {
            b'x' => pax_records(body, &mut next).ok_or_else(damaged)?,
            b'L' => next.name = Some(until_zero(body).to_vec()),
            b'K' => next.link = Some(until_zero(body).to_vec()),
            b'g' => {}
            _ => {
                let TarNext { name, link, .. } = std::mem::take(&mut next);
                let mut name = name.unwrap_or_else(|| {
                    let prefix = if &hdr[257..263] == b"ustar\0" { until_zero(&hdr[345..500]) } else { b"" };
                    let slash: &[u8] = if prefix.is_empty() { b"" } else { b"/" };
                    [prefix, slash, until_zero(&hdr[..100])].concat()
                });
                match kind {
                    b'1' => {
                        let to = link.unwrap_or_else(|| until_zero(&hdr[157..257]).to_vec());
                        let file = m.get(&str_val(to));
                        let file = file.ok_or("compress.tar_unpack: a link to a file that is not in front of it")?;
                        m.set(str_val(name), file);
                    }
                    b'2' | b'3' | b'4' | b'6' => {} // symbolic links, devices and pipes
                    b'S' => return Err("compress.tar_unpack: sparse files are not supported".into()),
                    _ => {
                        if kind == b'5' && !name.ends_with(b"/") {
                            name.push(b'/');
                        }
                        m.set(str_val(name), bytes_to_list(body));
                    }
                }
            }
        }
    }
}

const ZIP_FILE: u32 = 0x0403_4b50;
const ZIP_ENTRY: u32 = 0x0201_4b50;
const ZIP_END: u32 = 0x0605_4b50;

pub(crate) fn zip_pack(entries: &Value) -> Result<Value, String> {
    let Value::Map(m) = entries else {
        return Err("compress.zip_pack: expected map<str, str|bytes>".into());
    };
    let m = m.borrow();
    if m.len() > 65535 {
        return Err("compress.zip_pack: more than 65535 files".into());
    }
    let count = m.len() as u16;
    let mut out = Vec::new();
    let mut table = Vec::new();
    for (k, v) in m.iter() {
        let name = text_of(k)?;
        let name = name.as_bytes();
        if name.len() > 65535 {
            return Err("compress.zip_pack: a name is longer than 65535 bytes".into());
        }
        let raw = val_bytes(v, "compress.zip_pack")?;
        let packed = deflate_compress(&raw);
        if out.len() + raw.len().max(packed.len()) + name.len() + 30 > 0xffff_0000 {
            return Err("compress.zip_pack: the archive has 4 GB or more".into());
        }
        // What the file and its entry in the table have in common.
        let mut common = Vec::with_capacity(26);
        common.extend_from_slice(&20u16.to_le_bytes()); // needs version 2.0
        common.extend_from_slice(&if name.is_ascii() { 0u16 } else { 0x800 }.to_le_bytes()); // the name is UTF-8
        common.extend_from_slice(&8u16.to_le_bytes()); // deflate
        common.extend_from_slice(&[0, 0, 0x21, 0]); // 1980-01-01, the first date that there is
        common.extend_from_slice(&crc32_bytes(&raw).to_le_bytes());
        common.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        common.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        common.extend_from_slice(&(name.len() as u16).to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());

        table.extend_from_slice(&ZIP_ENTRY.to_le_bytes());
        table.extend_from_slice(&20u16.to_le_bytes());
        table.extend_from_slice(&common);
        table.extend_from_slice(&[0; 10]);
        table.extend_from_slice(&(out.len() as u32).to_le_bytes());
        table.extend_from_slice(name);

        out.extend_from_slice(&ZIP_FILE.to_le_bytes());
        out.extend_from_slice(&common);
        out.extend_from_slice(name);
        out.extend_from_slice(&packed);
    }
    let start = out.len() as u32;
    out.extend_from_slice(&table);
    out.extend_from_slice(&ZIP_END.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&(table.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&[0; 2]);
    Ok(bytes_to_list(&out))
}

/// The table at the end of the archive says what is in it. The headers in
/// front of the files repeat it, but a program that writes to a stream leaves
/// the sizes out there.
pub(crate) fn zip_unpack(data: &[u8], mut max: usize) -> Result<Value, String> {
    let cut = || "compress.zip_unpack: not a zip archive, or cut off".to_string();
    let damaged = || "compress.zip_unpack: the table of files is damaged".to_string();
    // The end record has 22 bytes and a comment of up to 65535.
    let last = data.len().checked_sub(22).ok_or_else(cut)?;
    let end = (last.saturating_sub(65535)..=last)
        .rev()
        .find(|&at| le32(data, at) == ZIP_END && le16(data, at + 20) == last - at)
        .ok_or_else(cut)?;
    let count = le16(data, end + 10);
    let (size, offset) = (le32(data, end + 12), le32(data, end + 16));
    if count == 0xffff || size == u32::MAX || offset == u32::MAX {
        return Err("compress.zip_unpack: zip64 archives are not supported".into());
    }
    let table = end.checked_sub(size as usize).ok_or_else(damaged)?;
    // Other data can stand in front of the archive.
    let front = table.checked_sub(offset as usize).ok_or_else(damaged)?;
    let mut m = LumenMap::default();
    let mut pos = table;
    for _ in 0..count {
        if pos + 46 > end || le32(data, pos) != ZIP_ENTRY {
            return Err(damaged());
        }
        let entry = &data[pos..pos + 46];
        let name = data.get(pos + 46..pos + 46 + le16(entry, 28)).ok_or_else(damaged)?;
        pos += 46 + name.len() + le16(entry, 30) + le16(entry, 32);

        let file = front + le32(entry, 42) as usize;
        if file + 30 > table || le32(data, file) != ZIP_FILE {
            return Err(damaged());
        }
        let start = file + 30 + le16(data, file + 26) + le16(data, file + 28);
        let packed = le32(entry, 20) as usize;
        if start + packed > table || !data[file + 30..].starts_with(name) || le16(data, file + 26) != name.len() {
            return Err(damaged());
        }
        if le16(entry, 8) & 1 != 0 {
            return Err("compress.zip_unpack: a file is encrypted".into());
        }
        let packed = &data[start..start + packed];
        let raw = match le16(entry, 10) {
            0 => {
                check_size(packed.len(), max)?;
                packed.to_vec()
            }
            8 => deflate_decompress(packed, max)?,
            method => return Err(format!("compress.zip_unpack: unsupported method {method}")),
        };
        max -= raw.len(); // what the other files may take
        if raw.len() != le32(entry, 24) as usize || crc32_bytes(&raw) != le32(entry, 16) {
            return Err("compress.zip_unpack: the data of a file is damaged".into());
        }
        m.set(str_val(name), bytes_to_list(&raw));
    }
    if pos != end {
        return Err(damaged());
    }
    Ok(Value::new_map(m))
}
