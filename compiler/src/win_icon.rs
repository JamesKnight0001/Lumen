//! The icon of a Windows executable, written as a COFF object the linker takes
//! like any other. No resource compiler is needed, so `--icon` works with the
//! toolchain Lumen installs.
//!
//! The object has one `.rsrc` section: a three-level directory (type, id,
//! language), then a data entry per resource, then the resources. Windows shows
//! the group with the lowest id, which lists the images and their sizes.

const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;
const LANGUAGE: u32 = 0x409;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// One image: the 8 bytes that describe it in an `.ico` (width, height, colors,
/// reserved, planes, bits per pixel), and its content.
struct Image<'a> {
    header: [u8; 8],
    data: &'a [u8],
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// The images in an `.ico` file, or the one in a `.png`.
fn images(file: &[u8]) -> Result<Vec<Image<'_>>, String> {
    if file.starts_with(PNG) {
        let side = |at: usize| {
            let b: [u8; 4] = file.get(at..at + 4)?.try_into().ok()?;
            Some(u32::from_be_bytes(b))
        };
        return match (file.get(12..16), side(16), side(20)) {
            (Some(b"IHDR"), Some(w), Some(h)) => Ok(vec![Image {
                // 256 and more are written as 0.
                header: [
                    u8::try_from(w).unwrap_or(0),
                    u8::try_from(h).unwrap_or(0),
                    0,
                    0,
                    1,
                    0,
                    32,
                    0,
                ],
                data: file,
            }]),
            _ => Err("the PNG has no header".to_string()),
        };
    }
    if file.get(..4) != Some(&[0, 0, 1, 0]) {
        return Err("it is neither an .ico nor a .png file".to_string());
    }
    let count = u16_at(file, 4).unwrap_or(0);
    let entry = |i: usize| {
        let at = 6 + 16 * i;
        let (size, start) = (u32_at(file, at + 8)?, u32_at(file, at + 12)?);
        Some(Image {
            header: file.get(at..at + 8)?.try_into().ok()?,
            data: file.get(start..start.checked_add(size)?)?,
        })
    };
    match (0..count).map(entry).collect::<Option<Vec<_>>>() {
        Some(images) if !images.is_empty() => Ok(images),
        _ => Err("the .ico file is empty or cut short".to_string()),
    }
}

/// A COFF object for x86-64 Windows with the icon in `file`, the content of an
/// `.ico` or `.png`.
pub fn resource_object(file: &[u8]) -> Result<Vec<u8>, String> {
    let images = images(file)?;
    let mut group = vec![0, 0, 1, 0];
    group.extend((images.len() as u16).to_le_bytes());
    for (i, image) in images.iter().enumerate() {
        group.extend(image.header);
        group.extend((image.data.len() as u32).to_le_bytes());
        group.extend((i as u16 + 1).to_le_bytes());
    }
    let icons: Vec<&[u8]> = images.iter().map(|i| i.data).collect();
    let (section, relocations) =
        resource_section(&[(RT_ICON, icons), (RT_GROUP_ICON, vec![&group])]);
    Ok(coff_object(&section, &relocations))
}

/// The `.rsrc` section, and the offsets that hold an address in the section.
/// Resources of each type get the ids 1, 2, 3...
fn resource_section(types: &[(u32, Vec<&[u8]>)]) -> (Vec<u8>, Vec<u32>) {
    const DIRECTORY: usize = 16;
    const ENTRY: usize = 8;
    const DATA_ENTRY: usize = 16;
    const SUBDIRECTORY: u32 = 1 << 31;
    let count: usize = types.iter().map(|(_, r)| r.len()).sum();
    let ids_at = DIRECTORY + ENTRY * types.len();
    let languages_at = ids_at + DIRECTORY * types.len() + ENTRY * count;
    let entries_at = languages_at + (DIRECTORY + ENTRY) * count;
    let mut data_at = entries_at + DATA_ENTRY * count;

    fn directory(out: &mut Vec<u8>, entries: usize) {
        out.extend([0; 14]);
        out.extend((entries as u16).to_le_bytes());
    }
    let mut out = Vec::new();
    directory(&mut out, types.len());
    let mut at = ids_at;
    for (kind, resources) in types {
        out.extend(kind.to_le_bytes());
        out.extend((at as u32 | SUBDIRECTORY).to_le_bytes());
        at += DIRECTORY + ENTRY * resources.len();
    }
    let mut at = languages_at;
    for (_, resources) in types {
        directory(&mut out, resources.len());
        for id in 1..=resources.len() as u32 {
            out.extend(id.to_le_bytes());
            out.extend((at as u32 | SUBDIRECTORY).to_le_bytes());
            at += DIRECTORY + ENTRY;
        }
    }
    for i in 0..count {
        directory(&mut out, 1);
        out.extend(LANGUAGE.to_le_bytes());
        out.extend(((entries_at + DATA_ENTRY * i) as u32).to_le_bytes());
    }
    let all = || types.iter().flat_map(|(_, r)| r);
    let mut relocations = Vec::new();
    for data in all() {
        relocations.push(out.len() as u32);
        out.extend((data_at as u32).to_le_bytes());
        out.extend((data.len() as u32).to_le_bytes());
        out.extend([0; 8]);
        data_at += data.len().next_multiple_of(8);
    }
    for data in all() {
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(8), 0);
    }
    (out, relocations)
}

fn coff_object(section: &[u8], relocations: &[u32]) -> Vec<u8> {
    const NAME: &[u8; 8] = b".rsrc\0\0\0";
    const HEADERS: usize = 20 + 40;
    // Initialized data, 8-byte alignment, readable.
    const CHARACTERISTICS: u32 = 0x4040_0040;
    const IMAGE_REL_AMD64_ADDR32NB: u16 = 3;
    let relocations_at = HEADERS + section.len();
    let symbols_at = relocations_at + 10 * relocations.len();
    let mut out = Vec::with_capacity(symbols_at + 22);
    let long = |out: &mut Vec<u8>, v: usize| out.extend((v as u32).to_le_bytes());
    let short = |out: &mut Vec<u8>, v: u16| out.extend(v.to_le_bytes());
    // File header: machine, one section, no time stamp, one symbol.
    short(&mut out, 0x8664);
    short(&mut out, 1);
    long(&mut out, 0);
    long(&mut out, symbols_at);
    long(&mut out, 1);
    long(&mut out, 0);
    // Section header.
    out.extend(NAME);
    long(&mut out, 0);
    long(&mut out, 0);
    long(&mut out, section.len());
    long(&mut out, HEADERS);
    long(&mut out, relocations_at);
    long(&mut out, 0);
    short(&mut out, relocations.len() as u16);
    short(&mut out, 0);
    out.extend(CHARACTERISTICS.to_le_bytes());
    out.extend_from_slice(section);
    for at in relocations {
        out.extend(at.to_le_bytes());
        long(&mut out, 0);
        short(&mut out, IMAGE_REL_AMD64_ADDR32NB);
    }
    // The section's symbol: offset 0 of section 1, no type, static, no more
    // records. Then an empty string table.
    out.extend(NAME);
    long(&mut out, 0);
    short(&mut out, 1);
    short(&mut out, 0);
    out.extend([3, 0]);
    long(&mut out, 4);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_icon_file_says_what_is_wrong() {
        let error = |file: &[u8]| resource_object(file).unwrap_err();
        assert!(error(b"GIF89a").contains("neither"));
        assert!(error(b"").contains("neither"));
        assert!(error(&[0, 0, 1, 0, 0, 0]).contains("empty or cut short"));
        // One image that claims more bytes than the file has.
        let mut ico = vec![0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0];
        ico.extend(u32::MAX.to_le_bytes());
        ico.extend(22u32.to_le_bytes());
        assert!(error(&ico).contains("cut short"));
        assert!(error(PNG).contains("no header"));
    }

    #[test]
    fn addresses_point_at_the_images() {
        let (section, relocations) = resource_section(&[
            (RT_ICON, vec![b"abc", b"defgh"]),
            (RT_GROUP_ICON, vec![b"xy"]),
        ]);
        let found: Vec<&[u8]> = relocations
            .iter()
            .map(|&at| {
                let start = u32_at(&section, at as usize).unwrap();
                &section[start..start + u32_at(&section, at as usize + 4).unwrap()]
            })
            .collect();
        assert_eq!(found, [&b"abc"[..], b"defgh", b"xy"]);
    }
}
