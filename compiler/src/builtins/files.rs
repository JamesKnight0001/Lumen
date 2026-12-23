//! Builtin table: path, fs, bits, bytes, crypto, regex, proc and http.
use super::*;

/// The count of `crypto.random_bytes` and `crypto.random_hex`. `bytes.c` has
/// the same limit.
fn random_count(v: &Value, who: &str) -> Result<usize, String> {
    let n = int_of(v).max(0) as usize;
    if n > 1 << 24 {
        return Err(format!("{who}: the count must be at most 16777216"));
    }
    Ok(n)
}

pub(super) const TABLE: &[ModuleFn] = &[
    // ---- path.* -------------------------------------------------------------
    ModuleFn {
        module: "path",
        name: "join",
        arity: 2,
        symbol: "lumen_path_join",
        eval: |a| {
            let p1 = byte_chars_arg(a, 0);
            let p2 = byte_chars_arg(a, 1);
            if p2.is_empty() {
                return Ok(chars_val(path_normalize_str(&p1)));
            }
            if path_is_abs_str(&p2) || p1.is_empty() {
                return Ok(chars_val(path_normalize_str(&p2)));
            }
            Ok(chars_val(path_normalize_str(&format!("{p1}/{p2}"))))
        },
    },
    ModuleFn {
        module: "path",
        name: "dirname",
        arity: 1,
        symbol: "lumen_path_dirname",
        eval: |a| Ok(chars_val(path_dirname_str(&byte_chars_arg(a, 0)))),
    },
    ModuleFn {
        module: "path",
        name: "basename",
        arity: 1,
        symbol: "lumen_path_basename",
        eval: |a| Ok(chars_val(path_basename_str(&byte_chars_arg(a, 0)))),
    },
    ModuleFn {
        module: "path",
        name: "stem",
        arity: 1,
        symbol: "lumen_path_stem",
        eval: |a| {
            let base = path_basename_str(&byte_chars_arg(a, 0));
            let (stem, _) = path_split_ext_base(&base);
            Ok(chars_val(stem))
        },
    },
    ModuleFn {
        module: "path",
        name: "ext",
        arity: 1,
        symbol: "lumen_path_ext",
        eval: |a| {
            let base = path_basename_str(&byte_chars_arg(a, 0));
            let (_, ext) = path_split_ext_base(&base);
            Ok(chars_val(ext))
        },
    },
    ModuleFn {
        module: "path",
        name: "normalize",
        arity: 1,
        symbol: "lumen_path_normalize",
        eval: |a| Ok(chars_val(path_normalize_str(&byte_chars_arg(a, 0)))),
    },
    ModuleFn {
        module: "path",
        name: "is_abs",
        arity: 1,
        symbol: "lumen_path_is_abs",
        eval: |a| Ok(Value::Bool(path_is_abs_str(&byte_chars_arg(a, 0)))),
    },
    ModuleFn {
        module: "path",
        name: "with_ext",
        arity: 2,
        symbol: "lumen_path_with_ext",
        eval: |a| {
            let p = byte_chars_arg(a, 0);
            let ext_in = byte_chars_arg(a, 1);
            let fwd = path_to_fwd(&p);
            let dir = path_dirname_str(&fwd);
            let base = path_basename_str(&fwd);
            let (stem, _) = path_split_ext_base(&base);
            let new_base = if ext_in.is_empty() {
                stem.to_string()
            } else if ext_in.starts_with('.') {
                format!("{stem}{ext_in}")
            } else {
                format!("{stem}.{ext_in}")
            };
            let combined = if dir.is_empty() {
                new_base
            } else if dir.ends_with('/') {
                format!("{dir}{new_base}")
            } else {
                format!("{dir}/{new_base}")
            };
            Ok(chars_val(combined))
        },
    },
    ModuleFn {
        module: "path",
        name: "abs",
        arity: 1,
        symbol: "lumen_path_abs",
        eval: |a| {
            let p = str_arg(a, 0);
            if path_is_abs_str(&p) {
                Ok(str_val(path_normalize_str(&p)))
            } else {
                let cwd = std::env::current_dir()
                    .map(|c| c.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| ".".to_string());
                Ok(str_val(path_normalize_str(&format!("{cwd}/{p}"))))
            }
        },
    },
    // ---- fs.* ---------------------------------------------------------------
    ModuleFn {
        module: "fs",
        name: "read_text",
        arity: 1,
        symbol: "lumen_fs_read_text",
        eval: |a| match std::fs::read(str_arg(a, 0)) {
            Ok(b) => Ok(str_val(&b)),
            Err(_) => Ok(Value::Nil),
        },
    },
    // `embed` replaces this call with the text of the file.
    ModuleFn {
        module: "fs",
        name: "embed_text",
        arity: 1,
        symbol: "lumen_fs_embed_text",
        eval: |_| Err("fs.embed_text was not replaced by its file".into()),
    },
    // `embed` replaces the path with the content of the file in base64.
    ModuleFn {
        module: "fs",
        name: "embed_bytes",
        arity: 1,
        symbol: "lumen_fs_embed_bytes",
        eval: |a| match b64_decode_vec(&str_arg(a, 0)) {
            Some(b) => Ok(list_val(
                b.into_iter().map(|x| Value::Int(x as i64)).collect(),
            )),
            None => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "fs",
        name: "write_text",
        arity: 2,
        symbol: "lumen_fs_write_text",
        eval: |a| {
            Ok(Value::Bool(
                std::fs::write(str_arg(a, 0), data_arg(a, 1)).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "fs",
        name: "append_text",
        arity: 2,
        symbol: "lumen_fs_append_text",
        eval: |a| {
            use std::io::Write;
            let ok = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(str_arg(a, 0))
                .and_then(|mut f| f.write_all(&data_arg(a, 1)))
                .is_ok();
            Ok(Value::Bool(ok))
        },
    },
    ModuleFn {
        module: "fs",
        name: "read_bytes",
        arity: 1,
        symbol: "lumen_fs_read_bytes",
        eval: |a| match std::fs::read(str_arg(a, 0)) {
            Ok(b) => Ok(list_val(
                b.into_iter().map(|x| Value::Int(x as i64)).collect(),
            )),
            Err(_) => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "fs",
        name: "write_bytes",
        arity: 2,
        symbol: "lumen_fs_write_bytes",
        eval: |a| {
            let p = str_arg(a, 0);
            let data = val_bytes(arg(a, 1)?, "fs.write_bytes")?;
            Ok(Value::Bool(std::fs::write(p, data).is_ok()))
        },
    },
    ModuleFn {
        module: "fs",
        name: "exists",
        arity: 1,
        symbol: "lumen_fs_exists",
        eval: |a| Ok(Value::Bool(std::path::Path::new(&str_arg(a, 0)).exists())),
    },
    ModuleFn {
        module: "fs",
        name: "is_file",
        arity: 1,
        symbol: "lumen_fs_is_file",
        eval: |a| Ok(Value::Bool(std::path::Path::new(&str_arg(a, 0)).is_file())),
    },
    ModuleFn {
        module: "fs",
        name: "is_dir",
        arity: 1,
        symbol: "lumen_fs_is_dir",
        eval: |a| Ok(Value::Bool(std::path::Path::new(&str_arg(a, 0)).is_dir())),
    },
    ModuleFn {
        module: "fs",
        name: "size",
        arity: 1,
        symbol: "lumen_fs_size",
        eval: |a| match std::fs::metadata(str_arg(a, 0)) {
            Ok(m) if m.is_file() => Ok(Value::Int(m.len() as i64)),
            _ => Ok(Value::Int(-1)),
        },
    },
    ModuleFn {
        module: "fs",
        name: "mkdir_all",
        arity: 1,
        symbol: "lumen_fs_mkdir_all",
        eval: |a| Ok(Value::Bool(std::fs::create_dir_all(str_arg(a, 0)).is_ok())),
    },
    ModuleFn {
        module: "fs",
        name: "remove",
        arity: 1,
        symbol: "lumen_fs_remove",
        eval: |a| {
            let p = str_arg(a, 0);
            let ok = std::fs::remove_file(&p).is_ok() || std::fs::remove_dir(&p).is_ok();
            Ok(Value::Bool(ok))
        },
    },
    ModuleFn {
        module: "fs",
        name: "remove_all",
        arity: 1,
        symbol: "lumen_fs_remove_all",
        eval: |a| {
            let p = str_arg(a, 0);
            let path = std::path::Path::new(&p);
            let ok = if path.is_dir() {
                std::fs::remove_dir_all(path).is_ok()
            } else {
                std::fs::remove_file(path).is_ok()
            };
            Ok(Value::Bool(ok))
        },
    },
    ModuleFn {
        module: "fs",
        name: "copy",
        arity: 2,
        symbol: "lumen_fs_copy",
        eval: |a| {
            Ok(Value::Bool(
                std::fs::copy(str_arg(a, 0), str_arg(a, 1)).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "fs",
        name: "rename",
        arity: 2,
        symbol: "lumen_fs_rename",
        eval: |a| {
            Ok(Value::Bool(
                std::fs::rename(str_arg(a, 0), str_arg(a, 1)).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "fs",
        name: "sync_dir",
        arity: 1,
        symbol: "lumen_fs_sync_dir",
        eval: |a| Ok(Value::Bool(fs_sync_dir(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "fs",
        name: "list",
        arity: 1,
        symbol: "lumen_fs_list",
        eval: |a| match std::fs::read_dir(str_arg(a, 0)) {
            Ok(rd) => {
                let mut names: Vec<String> = rd
                    .filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                Ok(list_val(names.into_iter().map(str_val).collect()))
            }
            Err(_) => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "fs",
        name: "walk",
        arity: 1,
        symbol: "lumen_fs_walk",
        eval: |a| {
            let root = str_arg(a, 0);
            let mut out = Vec::new();
            match fs_walk_collect(std::path::Path::new(&root), "", &mut out) {
                Ok(()) => {
                    out.sort();
                    Ok(list_val(out.into_iter().map(str_val).collect()))
                }
                Err(_) => Ok(Value::Nil),
            }
        },
    },
    ModuleFn {
        module: "fs",
        name: "temp_dir",
        arity: 0,
        symbol: "lumen_fs_temp_dir",
        eval: |_| {
            let p = std::env::temp_dir().to_string_lossy().into_owned();
            Ok(str_val(path_normalize_str(&p)))
        },
    },
    // ---- bits.* -------------------------------------------------------------
    ModuleFn {
        module: "bits",
        name: "popcount",
        arity: 1,
        symbol: "lumen_bits_popcount",
        eval: |a| {
            let v = int_of(arg(a, 0)?) as u64;
            Ok(Value::Int(v.count_ones() as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "clz32",
        arity: 1,
        symbol: "lumen_bits_clz32",
        eval: |a| {
            Ok(Value::Int(
                (int_of(arg(a, 0)?) as u32).leading_zeros() as i64
            ))
        },
    },
    ModuleFn {
        module: "bits",
        name: "ctz32",
        arity: 1,
        symbol: "lumen_bits_ctz32",
        eval: |a| {
            Ok(Value::Int(
                (int_of(arg(a, 0)?) as u32).trailing_zeros() as i64
            ))
        },
    },
    ModuleFn {
        module: "bits",
        name: "rotl32",
        arity: 2,
        symbol: "lumen_bits_rotl32",
        eval: |a| {
            let x = int_of(arg(a, 0)?) as u32;
            let n = (int_of(arg(a, 1)?) & 31) as u32;
            Ok(Value::Int(x.rotate_left(n) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "rotr32",
        arity: 2,
        symbol: "lumen_bits_rotr32",
        eval: |a| {
            let x = int_of(arg(a, 0)?) as u32;
            let n = (int_of(arg(a, 1)?) & 31) as u32;
            Ok(Value::Int(x.rotate_right(n) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "bswap32",
        arity: 1,
        symbol: "lumen_bits_bswap32",
        eval: |a| Ok(Value::Int((int_of(arg(a, 0)?) as u32).swap_bytes() as i64)),
    },
    ModuleFn {
        module: "bits",
        name: "bit_len",
        arity: 1,
        symbol: "lumen_bits_bit_len",
        eval: |a| {
            let v = int_of(arg(a, 0)?) as u64;
            Ok(Value::Int((64 - v.leading_zeros()) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "get",
        arity: 2,
        symbol: "lumen_bits_get",
        eval: |a| {
            let v = int_of(arg(a, 0)?) as u64;
            let i = int_of(arg(a, 1)?);
            Ok(Value::Bool(
                (0..64).contains(&i) && ((v >> (i as u32)) & 1) != 0,
            ))
        },
    },
    ModuleFn {
        module: "bits",
        name: "set",
        arity: 2,
        symbol: "lumen_bits_set",
        eval: |a| {
            let v = int_of(arg(a, 0)?);
            let i = int_of(arg(a, 1)?);
            if !(0..64).contains(&i) {
                return Ok(Value::Int(v));
            }
            Ok(Value::Int(((v as u64) | (1u64 << (i as u32))) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "clear",
        arity: 2,
        symbol: "lumen_bits_clear",
        eval: |a| {
            let v = int_of(arg(a, 0)?);
            let i = int_of(arg(a, 1)?);
            if !(0..64).contains(&i) {
                return Ok(Value::Int(v));
            }
            Ok(Value::Int(((v as u64) & !(1u64 << (i as u32))) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "toggle",
        arity: 2,
        symbol: "lumen_bits_toggle",
        eval: |a| {
            let v = int_of(arg(a, 0)?);
            let i = int_of(arg(a, 1)?);
            if !(0..64).contains(&i) {
                return Ok(Value::Int(v));
            }
            Ok(Value::Int(((v as u64) ^ (1u64 << (i as u32))) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f64_to_u64",
        arity: 1,
        symbol: "lumen_bits_f64_to_u64",
        eval: |a| {
            let d = math_arg(a, 0, "bits.f64_to_u64")?;
            Ok(Value::Int(d.to_bits() as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "u64_to_f64",
        arity: 1,
        symbol: "lumen_bits_u64_to_f64",
        eval: |a| {
            let u = int_of(arg(a, 0)?) as u64;
            Ok(Value::Float(f64::from_bits(u)))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f64_hi32",
        arity: 1,
        symbol: "lumen_bits_f64_hi32",
        eval: |a| {
            let d = math_arg(a, 0, "bits.f64_hi32")?;
            Ok(Value::Int(((d.to_bits() >> 32) & 0xFFFF_FFFF) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f64_lo32",
        arity: 1,
        symbol: "lumen_bits_f64_lo32",
        eval: |a| {
            let d = math_arg(a, 0, "bits.f64_lo32")?;
            Ok(Value::Int((d.to_bits() & 0xFFFF_FFFF) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f64_from_parts",
        arity: 2,
        symbol: "lumen_bits_f64_from_parts",
        eval: |a| {
            let hi = (int_of(arg(a, 0)?) as u32) as u64;
            let lo = (int_of(arg(a, 1)?) as u32) as u64;
            Ok(Value::Float(f64::from_bits((hi << 32) | lo)))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f32_to_u32",
        arity: 1,
        symbol: "lumen_bits_f32_to_u32",
        eval: |a| {
            let f = math_arg(a, 0, "bits.f32_to_u32")? as f32;
            Ok(Value::Int(f.to_bits() as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "u32_to_f32",
        arity: 1,
        symbol: "lumen_bits_u32_to_f32",
        eval: |a| {
            let u = int_of(arg(a, 0)?) as u32;
            Ok(Value::Float(f32::from_bits(u) as f64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f32_to_f16",
        arity: 1,
        symbol: "lumen_bits_f32_to_f16",
        eval: |a| {
            let f = math_arg(a, 0, "bits.f32_to_f16")? as f32;
            Ok(Value::Int(f32_to_f16_bits(f) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f16_to_f32",
        arity: 1,
        symbol: "lumen_bits_f16_to_f32",
        eval: |a| {
            let h = int_of(arg(a, 0)?) as u16;
            Ok(Value::Float(f16_bits_to_f32(h) as f64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "f32_to_bf16",
        arity: 1,
        symbol: "lumen_bits_f32_to_bf16",
        eval: |a| {
            let f = math_arg(a, 0, "bits.f32_to_bf16")? as f32;
            Ok(Value::Int(f32_to_bf16_bits(f) as i64))
        },
    },
    ModuleFn {
        module: "bits",
        name: "bf16_to_f32",
        arity: 1,
        symbol: "lumen_bits_bf16_to_f32",
        eval: |a| {
            let b = int_of(arg(a, 0)?) as u16;
            Ok(Value::Float(bf16_bits_to_f32(b) as f64))
        },
    },
    // ---- bytes.* ------------------------------------------------------------
    ModuleFn {
        module: "bytes",
        name: "from_str",
        arity: 1,
        symbol: "lumen_bytes_from_str",
        eval: |a| {
            Ok(list_val(data_arg(a, 0).into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "to_str",
        arity: 1,
        symbol: "lumen_bytes_to_str",
        eval: |a| {
            let b = val_bytes(arg(a, 0)?, "bytes.to_str")?;
            Ok(str_val(&b))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "to_hex",
        arity: 1,
        symbol: "lumen_bytes_to_hex",
        eval: |a| {
            let b = val_bytes(arg(a, 0)?, "bytes.to_hex")?;
            Ok(str_val(bytes_to_hex_str(&b)))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "from_hex",
        arity: 1,
        symbol: "lumen_bytes_from_hex",
        eval: |a| match hex_decode_str(&str_arg(a, 0)) {
            Some(b) => Ok(list_val(
                b.into_iter().map(|x| Value::Int(x as i64)).collect(),
            )),
            None => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "bytes",
        name: "b64_encode",
        arity: 1,
        symbol: "lumen_bytes_b64_encode",
        eval: |a| {
            let b = val_bytes(arg(a, 0)?, "bytes.b64_encode")?;
            Ok(str_val(b64_encode_bytes(&b)))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "b64_decode",
        arity: 1,
        symbol: "lumen_bytes_b64_decode",
        eval: |a| match b64_decode_vec(&str_arg(a, 0)) {
            Some(b) => Ok(str_val(&b)),
            None => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "bytes",
        name: "b64_decode_bytes",
        arity: 1,
        symbol: "lumen_bytes_b64_decode_bytes",
        eval: |a| match b64_decode_vec(&str_arg(a, 0)) {
            Some(b) => Ok(list_val(
                b.into_iter().map(|x| Value::Int(x as i64)).collect(),
            )),
            None => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "bytes",
        name: "pack_u32_le",
        arity: 1,
        symbol: "lumen_bytes_pack_u32_le",
        eval: |a| {
            let n = int_of(arg(a, 0)?) as u32;
            Ok(list_val(
                n.to_le_bytes()
                    .iter()
                    .map(|&b| Value::Int(b as i64))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "pack_u32_be",
        arity: 1,
        symbol: "lumen_bytes_pack_u32_be",
        eval: |a| {
            let n = int_of(arg(a, 0)?) as u32;
            Ok(list_val(
                n.to_be_bytes()
                    .iter()
                    .map(|&b| Value::Int(b as i64))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "unpack_u32_le",
        arity: 2,
        symbol: "lumen_bytes_unpack_u32_le",
        eval: |a| {
            let b = val_bytes(arg(a, 0)?, "bytes.unpack_u32_le")?;
            let off = int_of(arg(a, 1)?);
            if off < 0 || (off as usize).saturating_add(4) > b.len() {
                return Ok(Value::Nil);
            }
            let o = off as usize;
            Ok(Value::Int(
                u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as i64,
            ))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "unpack_u32_be",
        arity: 2,
        symbol: "lumen_bytes_unpack_u32_be",
        eval: |a| {
            let b = val_bytes(arg(a, 0)?, "bytes.unpack_u32_be")?;
            let off = int_of(arg(a, 1)?);
            if off < 0 || (off as usize).saturating_add(4) > b.len() {
                return Ok(Value::Nil);
            }
            let o = off as usize;
            Ok(Value::Int(
                u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as i64,
            ))
        },
    },
    // ---- crypto.* -----------------------------------------------------------
    ModuleFn {
        module: "crypto",
        name: "sha256",
        arity: 1,
        symbol: "lumen_crypto_sha256",
        eval: |a| {
            let data = val_bytes(arg(a, 0)?, "crypto.sha256")?;
            Ok(str_val(bytes_to_hex_str(&crate::sha256::digest(&data))))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "hmac_sha256",
        arity: 2,
        symbol: "lumen_crypto_hmac_sha256",
        eval: |a| {
            let k = val_bytes(arg(a, 0)?, "crypto.hmac_sha256")?;
            let m = val_bytes(arg(a, 1)?, "crypto.hmac_sha256")?;
            Ok(str_val(bytes_to_hex_str(&hmac_sha256_bytes(&k, &m))))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "fnv1a",
        arity: 1,
        symbol: "lumen_crypto_fnv1a",
        eval: |a| {
            let d = val_bytes(arg(a, 0)?, "crypto.fnv1a")?;
            Ok(Value::Int(fnv1a32_bytes(&d) as i64))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "crc32",
        arity: 1,
        symbol: "lumen_crypto_crc32",
        eval: |a| {
            let d = val_bytes(arg(a, 0)?, "crypto.crc32")?;
            Ok(Value::Int(crc32_bytes(&d) as i64))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "random_bytes",
        arity: 1,
        symbol: "lumen_crypto_random_bytes",
        eval: |a| {
            let n = random_count(arg(a, 0)?, "crypto.random_bytes")?;
            let mut buf = vec![0u8; n];
            fill_csprng(&mut buf)?;
            Ok(list_val(
                buf.into_iter().map(|b| Value::Int(b as i64)).collect(),
            ))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "random_hex",
        arity: 1,
        symbol: "lumen_crypto_random_hex",
        eval: |a| {
            let n = random_count(arg(a, 0)?, "crypto.random_hex")?;
            let mut buf = vec![0u8; n];
            fill_csprng(&mut buf)?;
            Ok(str_val(bytes_to_hex_str(&buf)))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "ct_eq",
        arity: 2,
        symbol: "lumen_crypto_ct_eq",
        eval: |a| {
            let x = val_bytes(arg(a, 0)?, "crypto.ct_eq")?;
            let y = val_bytes(arg(a, 1)?, "crypto.ct_eq")?;
            if x.len() != y.len() {
                return Ok(Value::Bool(false));
            }
            let mut diff = 0u8;
            for (u, v) in x.iter().zip(y.iter()) {
                diff |= u ^ v;
            }
            Ok(Value::Bool(diff == 0))
        },
    },
    // ---- regex.* ------------------------------------------------------------
    ModuleFn {
        module: "regex",
        name: "is_valid",
        arity: 1,
        symbol: "lumen_regex_is_valid",
        eval: |a| {
            Ok(Value::Bool(
                crate::regex_engine::Regex::compile(data_arg(a, 0)).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "regex",
        name: "is_match",
        arity: 2,
        symbol: "lumen_regex_is_match",
        eval: |a| {
            let Ok(re) = crate::regex_engine::Regex::compile(data_arg(a, 0)) else {
                return Ok(Value::Bool(false));
            };
            Ok(Value::Bool(re.is_match(&data_arg(a, 1))))
        },
    },
    ModuleFn {
        module: "regex",
        name: "find",
        arity: 2,
        symbol: "lumen_regex_find",
        eval: |a| {
            let Ok(re) = crate::regex_engine::Regex::compile(data_arg(a, 0)) else {
                return Ok(Value::Nil);
            };
            let txt = data_arg(a, 1);
            Ok(match re.find_span(&txt) {
                Some((s, e)) => str_val(&txt[s..e]),
                None => Value::Nil,
            })
        },
    },
    ModuleFn {
        module: "regex",
        name: "find_all",
        arity: 2,
        symbol: "lumen_regex_find_all",
        eval: |a| {
            let Ok(re) = crate::regex_engine::Regex::compile(data_arg(a, 0)) else {
                return Ok(list_val(Vec::new()));
            };
            let txt = data_arg(a, 1);
            Ok(list_val(
                re.find_all(&txt)
                    .into_iter()
                    .map(str_val)
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "regex",
        name: "replace",
        arity: 3,
        symbol: "lumen_regex_replace",
        eval: |a| {
            let txt = data_arg(a, 1);
            let Ok(re) = crate::regex_engine::Regex::compile(data_arg(a, 0)) else {
                return Ok(str_val(txt));
            };
            Ok(str_val(re.replace(&txt, &data_arg(a, 2))))
        },
    },
    ModuleFn {
        module: "regex",
        name: "replace_all",
        arity: 3,
        symbol: "lumen_regex_replace_all",
        eval: |a| {
            let txt = data_arg(a, 1);
            let Ok(re) = crate::regex_engine::Regex::compile(data_arg(a, 0)) else {
                return Ok(str_val(txt));
            };
            Ok(str_val(re.replace_all(&txt, &data_arg(a, 2))))
        },
    },
    ModuleFn {
        module: "regex",
        name: "split",
        arity: 2,
        symbol: "lumen_regex_split",
        eval: |a| {
            let txt = data_arg(a, 1);
            let Ok(re) = crate::regex_engine::Regex::compile(data_arg(a, 0)) else {
                return Ok(list_val(vec![str_val(txt)]));
            };
            Ok(list_val(
                re.split(&txt)
                    .into_iter()
                    .map(str_val)
                    .collect(),
            ))
        },
    },
    // ---- proc.* -------------------------------------------------------------
    ModuleFn {
        module: "proc",
        name: "run",
        arity: 2,
        symbol: "lumen_proc_run",
        eval: |a| {
            let cmd = str_arg(a, 0);
            let arg_list = match arg(a, 1)? {
                Value::List(xs) => xs.borrow().iter().map(as_str).collect::<Vec<_>>(),
                _ => return Err("proc.run: second argument must be list<str>".into()),
            };
            match std::process::Command::new(&cmd).args(&arg_list).output() {
                Ok(out) => Ok(proc_result_map(
                    out.status.code().unwrap_or(-1) as i64,
                    out.stdout,
                    out.stderr,
                )),
                Err(e) => Ok(proc_result_map(-1, Vec::new(), e.to_string().into_bytes())),
            }
        },
    },
    ModuleFn {
        module: "proc",
        name: "shell",
        arity: 1,
        symbol: "lumen_proc_shell",
        eval: |a| {
            let cmd = str_arg(a, 0);
            #[cfg(windows)]
            let res = std::process::Command::new("cmd.exe")
                .args(["/C", &cmd])
                .output();
            #[cfg(not(windows))]
            let res = std::process::Command::new("/bin/sh")
                .args(["-c", &cmd])
                .output();
            match res {
                Ok(out) => Ok(proc_result_map(
                    out.status.code().unwrap_or(-1) as i64,
                    out.stdout,
                    out.stderr,
                )),
                Err(e) => Ok(proc_result_map(-1, Vec::new(), e.to_string().into_bytes())),
            }
        },
    },
    ModuleFn {
        module: "proc",
        name: "output",
        arity: 2,
        symbol: "lumen_proc_output",
        eval: |a| {
            let cmd = str_arg(a, 0);
            let arg_list = match arg(a, 1)? {
                Value::List(xs) => xs.borrow().iter().map(as_str).collect::<Vec<_>>(),
                _ => return Err("proc.output: second argument must be list<str>".into()),
            };
            match std::process::Command::new(&cmd).args(&arg_list).output() {
                Ok(out) if out.status.success() => {
                    Ok(str_val(&out.stdout))
                }
                _ => Ok(Value::Nil),
            }
        },
    },
    ModuleFn {
        module: "proc",
        name: "which",
        arity: 1,
        symbol: "lumen_proc_which",
        eval: |a| {
            let name = str_arg(a, 0);
            if name.is_empty() {
                return Ok(Value::Nil);
            }
            let is_exec = |p: &std::path::Path| -> bool {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    p.is_file()
                        && p.metadata()
                            .map(|m| (m.permissions().mode() & 0o111) != 0)
                            .unwrap_or(false)
                }
                #[cfg(not(unix))]
                {
                    p.is_file()
                }
            };
            if name.contains(['/', '\\']) {
                let p = std::path::Path::new(&name);
                return Ok(if is_exec(p) {
                    str_val(path_normalize_str(&name))
                } else {
                    Value::Nil
                });
            }
            let path_env = std::env::var("PATH").unwrap_or_default();
            for dir in std::env::split_paths(&path_env) {
                let cand = dir.join(&name);
                if is_exec(&cand) {
                    return Ok(str_val(path_normalize_str(&cand.to_string_lossy())));
                }
                #[cfg(windows)]
                for ext in ["exe", "cmd", "bat"] {
                    let cand_e = dir.join(format!("{name}.{ext}"));
                    if cand_e.is_file() {
                        return Ok(str_val(path_normalize_str(&cand_e.to_string_lossy())));
                    }
                }
            }
            Ok(Value::Nil)
        },
    },
    // ---- http.* -------------------------------------------------------------
    ModuleFn {
        module: "http",
        name: "url_encode",
        arity: 1,
        symbol: "lumen_http_url_encode",
        eval: |a| Ok(str_val(crate::http::url_encode(data_arg(a, 0)))),
    },
    ModuleFn {
        module: "http",
        name: "url_decode",
        arity: 1,
        symbol: "lumen_http_url_decode",
        eval: |a| Ok(str_val(crate::http::url_decode(&data_arg(a, 0)))),
    },
    ModuleFn {
        module: "http",
        name: "get",
        arity: 1,
        symbol: "lumen_http_get",
        eval: |a| match crate::http::request("GET", &str_arg(a, 0), &[], &[]) {
            Ok(resp) => Ok(http_result_map(resp)),
            Err(_) => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "http",
        name: "post",
        arity: 3,
        symbol: "lumen_http_post",
        eval: |a| {
            let url = str_arg(a, 0);
            let body = data_arg(a, 1);
            let ctype = str_arg(a, 2);
            let hdrs = if ctype.is_empty() {
                Vec::new()
            } else {
                vec![("Content-Type".to_string(), ctype)]
            };
            match crate::http::request("POST", &url, &hdrs, &body) {
                Ok(resp) => Ok(http_result_map(resp)),
                Err(_) => Ok(Value::Nil),
            }
        },
    },
    ModuleFn {
        module: "http",
        name: "request",
        arity: 4,
        symbol: "lumen_http_request",
        eval: |a| {
            let method = str_arg(a, 0);
            let url = str_arg(a, 1);
            let hdrs = match arg(a, 2)? {
                Value::Map(m) => m
                    .borrow()
                    .iter()
                    .map(|(k, v)| (as_str(k), as_str(v)))
                    .collect::<Vec<_>>(),
                Value::Nil => Vec::new(),
                _ => return Err("http.request: headers must be a map or nil".into()),
            };
            let body = data_arg(a, 3);
            match crate::http::request(&method, &url, &hdrs, &body) {
                Ok(resp) => Ok(http_result_map(resp)),
                Err(_) => Ok(Value::Nil),
            }
        },
    },
];
