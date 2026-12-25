//! Builtin table: encoding, compress, crypto, datetime, log, cli and uuid, and more of json, regex and math.
use super::*;

fn byte_list(bytes: Vec<u8>) -> Value {
    list_val(bytes.into_iter().map(|b| Value::Int(b as i64)).collect())
}

pub(super) const TABLE: &[ModuleFn] = &[
    // ---- Wave L.2a: json/regex upgrades, encoding, compress, crypto, datetime, math extras, log, cli, uuid ----
    ModuleFn {
        module: "json",
        name: "pretty",
        arity: 2,
        symbol: "lumen_json_pretty",
        eval: crate::stdlib_l2::json_pretty,
    },
    ModuleFn {
        module: "json",
        name: "parse_result",
        arity: 1,
        symbol: "lumen_json_parse_result",
        eval: crate::stdlib_l2::json_parse_result,
    },
    ModuleFn {
        module: "regex",
        name: "compile",
        arity: 1,
        symbol: "lumen_regex_compile",
        eval: |a| {
            crate::stdlib_l2::regex_compile_h(&data_arg(a, 0)?, "").map(Value::Int)
        },
    },
    ModuleFn {
        module: "regex",
        name: "compile_flags",
        arity: 2,
        symbol: "lumen_regex_compile_flags",
        eval: |a| {
            crate::stdlib_l2::regex_compile_h(&data_arg(a, 0)?, &str_arg(a, 1)?).map(Value::Int)
        },
    },
    ModuleFn {
        module: "regex",
        name: "free",
        arity: 1,
        symbol: "lumen_regex_free",
        eval: |a| {
            let Value::Int(id) = arg(a, 0)? else { return Err("regex.free: invalid handle".into()) };
            crate::stdlib_l2::regex_free_h(*id);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "regex",
        name: "captures",
        arity: 2,
        symbol: "lumen_regex_captures",
        eval: |a| {
            crate::stdlib_l2::regex_captures(&data_arg(a, 0)?, &data_arg(a, 1)?)
        },
    },
    ModuleFn {
        module: "regex",
        name: "match_compiled",
        arity: 2,
        symbol: "lumen_regex_match_compiled",
        eval: |a| {
            let id = handle_of(arg(a, 0)?, "regex: invalid handle")?;
            let text = data_arg(a, 1)?;
            crate::stdlib_l2::regex_with_h(id, |r| {
                Value::Bool(r.is_match(&text))
            })
        },
    },
    ModuleFn {
        module: "regex",
        name: "find_compiled",
        arity: 2,
        symbol: "lumen_regex_find_compiled",
        eval: |a| {
            let id = handle_of(arg(a, 0)?, "regex: invalid handle")?;
            let text = data_arg(a, 1)?;
            crate::stdlib_l2::regex_with_h(id, |r| {
                match r.find_span(&text) {
                    Some((s, e)) => str_val(&text[s..e]),
                    None => Value::Nil,
                }
            })
        },
    },
    ModuleFn {
        module: "regex",
        name: "captures_compiled",
        arity: 2,
        symbol: "lumen_regex_captures_compiled",
        eval: |a| crate::stdlib_l2::regex_captures_h(handle_of(arg(a, 0)?, "regex: invalid handle")?, &data_arg(a, 1)?),
    },
    ModuleFn {
        module: "regex",
        name: "replace_compiled",
        arity: 3,
        symbol: "lumen_regex_replace_compiled",
        eval: |a| {
            let id = handle_of(arg(a, 0)?, "regex: invalid handle")?;
            let text = data_arg(a, 1)?;
            let with = data_arg(a, 2)?;
            crate::stdlib_l2::regex_with_h(id, |r| {
                str_val(r.replace_all(&text, &with))
            })
        },
    },
    ModuleFn {
        module: "encoding",
        name: "csv_parse",
        arity: 1,
        symbol: "lumen_encoding_csv_parse",
        eval: |a| Ok(crate::stdlib_l2::csv_parse(&data_arg(a, 0)?)),
    },
    ModuleFn {
        module: "encoding",
        name: "csv_stringify",
        arity: 1,
        symbol: "lumen_encoding_csv_stringify",
        eval: |a| crate::stdlib_l2::csv_stringify(arg(a, 0)?).map(str_val),
    },
    ModuleFn {
        module: "encoding",
        name: "from_codepoint",
        arity: 1,
        symbol: "lumen_encoding_from_codepoint",
        eval: |a| {
            let Value::Int(n) = arg(a, 0)? else {
                return Err("encoding.from_codepoint takes an int".into());
            };
            let c = u32::try_from(*n).ok().and_then(char::from_u32).ok_or(
                "encoding.from_codepoint: not a code point; give 0 to 0x10FFFF, outside 0xD800 to 0xDFFF",
            )?;
            Ok(str_val(c.to_string()))
        },
    },
    ModuleFn {
        module: "encoding",
        name: "codepoint",
        arity: 1,
        symbol: "lumen_encoding_codepoint",
        eval: |a| {
            let Value::Str(s) = arg(a, 0)? else {
                return Err("encoding.codepoint takes a string".into());
            };
            // The first character, or one broken byte.
            let first = s.pieces().into_iter().next();
            let c = first.as_ref().and_then(|p| p.as_utf8()).and_then(|p| p.chars().next());
            match c {
                Some(c) => Ok(Value::Int(c as i64)),
                None => Err("encoding.codepoint: the text does not start with a UTF-8 character".into()),
            }
        },
    },
    ModuleFn {
        module: "encoding",
        name: "b64url_encode",
        arity: 1,
        symbol: "lumen_encoding_b64url_encode",
        eval: |a| {
            Ok(str_val(crate::stdlib_l2::b64url_encode(&val_bytes(
                arg(a, 0)?,
                "encoding.b64url_encode",
            )?)))
        },
    },
    ModuleFn {
        module: "encoding",
        name: "b64url_decode",
        arity: 1,
        symbol: "lumen_encoding_b64url_decode",
        eval: |a| {
            crate::stdlib_l2::b64url_decode(&str_arg(a, 0)?)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "encoding",
        name: "toml_parse",
        arity: 1,
        symbol: "lumen_encoding_toml_parse",
        eval: |a| crate::stdlib_l2::toml_parse(&str_arg(a, 0)?),
    },
    ModuleFn {
        module: "encoding",
        name: "yaml_parse",
        arity: 1,
        symbol: "lumen_encoding_yaml_parse",
        eval: |a| Ok(crate::stdlib_l2::yaml_parse(&str_arg(a, 0)?)),
    },
    ModuleFn {
        module: "encoding",
        name: "xml_parse",
        arity: 1,
        symbol: "lumen_encoding_xml_parse",
        eval: |a| crate::stdlib_l2::xml_parse(&data_arg(a, 0)?),
    },
    ModuleFn {
        module: "encoding",
        name: "msgpack_encode",
        arity: 1,
        symbol: "lumen_encoding_msgpack_encode",
        eval: |a| Ok(crate::stdlib_l2::msgpack_encode(arg(a, 0)?)),
    },
    ModuleFn {
        module: "encoding",
        name: "msgpack_decode",
        arity: 1,
        symbol: "lumen_encoding_msgpack_decode",
        eval: |a| {
            crate::stdlib_l2::msgpack_decode(&val_bytes(arg(a, 0)?, "encoding.msgpack_decode")?)
        },
    },
    ModuleFn {
        module: "compress",
        name: "deflate",
        arity: 1,
        symbol: "lumen_compress_deflate",
        eval: |a| {
            Ok(list_val(
                crate::stdlib_l2::deflate_compress(&val_bytes(arg(a, 0)?, "compress.deflate")?)
                    .into_iter()
                    .map(|b| Value::Int(b as i64))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "compress",
        name: "inflate",
        arity: 1,
        symbol: "lumen_compress_inflate",
        eval: |a| {
            crate::stdlib_l2::deflate_decompress(&val_bytes(arg(a, 0)?, "compress.inflate")?, usize::MAX)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "compress",
        name: "inflate_max",
        arity: 2,
        symbol: "lumen_compress_inflate_max",
        eval: |a| {
            let max = max_bytes(arg(a, 1)?, "compress.inflate_max")?;
            crate::stdlib_l2::deflate_decompress(&val_bytes(arg(a, 0)?, "compress.inflate_max")?, max)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "compress",
        name: "gzip",
        arity: 1,
        symbol: "lumen_compress_gzip",
        eval: |a| {
            Ok(list_val(
                crate::stdlib_l2::gzip_compress(&val_bytes(arg(a, 0)?, "compress.gzip")?)
                    .into_iter()
                    .map(|b| Value::Int(b as i64))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "compress",
        name: "gunzip",
        arity: 1,
        symbol: "lumen_compress_gunzip",
        eval: |a| {
            crate::stdlib_l2::gzip_decompress(&val_bytes(arg(a, 0)?, "compress.gunzip")?, usize::MAX)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "compress",
        name: "gunzip_max",
        arity: 2,
        symbol: "lumen_compress_gunzip_max",
        eval: |a| {
            let max = max_bytes(arg(a, 1)?, "compress.gunzip_max")?;
            crate::stdlib_l2::gzip_decompress(&val_bytes(arg(a, 0)?, "compress.gunzip_max")?, max)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "compress",
        name: "zlib_compress",
        arity: 1,
        symbol: "lumen_compress_zlib_compress",
        eval: |a| {
            Ok(list_val(
                crate::stdlib_l2::zlib_compress(&val_bytes(arg(a, 0)?, "compress.zlib_compress")?)
                    .into_iter()
                    .map(|b| Value::Int(b as i64))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "compress",
        name: "zlib_decompress",
        arity: 1,
        symbol: "lumen_compress_zlib_decompress",
        eval: |a| {
            crate::stdlib_l2::zlib_decompress(&val_bytes(arg(a, 0)?, "compress.zlib_decompress")?, usize::MAX)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "compress",
        name: "zlib_decompress_max",
        arity: 2,
        symbol: "lumen_compress_zlib_decompress_max",
        eval: |a| {
            let max = max_bytes(arg(a, 1)?, "compress.zlib_decompress_max")?;
            crate::stdlib_l2::zlib_decompress(&val_bytes(arg(a, 0)?, "compress.zlib_decompress_max")?, max)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "compress",
        name: "tar_pack",
        arity: 1,
        symbol: "lumen_compress_tar_pack",
        eval: |a| crate::stdlib_l2::tar_pack(arg(a, 0)?),
    },
    ModuleFn {
        module: "compress",
        name: "tar_unpack",
        arity: 1,
        symbol: "lumen_compress_tar_unpack",
        eval: |a| crate::stdlib_l2::tar_unpack(&val_bytes(arg(a, 0)?, "compress.tar_unpack")?),
    },
    ModuleFn {
        module: "compress",
        name: "zip_pack",
        arity: 1,
        symbol: "lumen_compress_zip_pack",
        eval: |a| crate::stdlib_l2::zip_pack(arg(a, 0)?),
    },
    ModuleFn {
        module: "compress",
        name: "zip_unpack",
        arity: 1,
        symbol: "lumen_compress_zip_unpack",
        eval: |a| {
            crate::stdlib_l2::zip_unpack(&val_bytes(arg(a, 0)?, "compress.zip_unpack")?, usize::MAX)
        },
    },
    ModuleFn {
        module: "compress",
        name: "zip_unpack_max",
        arity: 2,
        symbol: "lumen_compress_zip_unpack_max",
        eval: |a| {
            let max = max_bytes(arg(a, 1)?, "compress.zip_unpack_max")?;
            crate::stdlib_l2::zip_unpack(&val_bytes(arg(a, 0)?, "compress.zip_unpack_max")?, max)
        },
    },
    ModuleFn {
        module: "compress",
        name: "zstd_available",
        arity: 0,
        symbol: "lumen_compress_zstd_available",
        eval: |_| Ok(Value::Bool(true)),
    },
    ModuleFn {
        module: "compress",
        name: "zstd_compress",
        arity: 2,
        symbol: "lumen_compress_zstd_compress",
        eval: |a| {
            Ok(list_val(
                crate::stdlib_l2::zstd_compress(&val_bytes(arg(a, 0)?, "compress.zstd_compress")?)
                    .into_iter()
                    .map(|b| Value::Int(b as i64))
                    .collect(),
            ))
        },
    },
    ModuleFn {
        module: "compress",
        name: "zstd_decompress",
        arity: 1,
        symbol: "lumen_compress_zstd_decompress",
        eval: |a| {
            crate::stdlib_l2::zstd_decompress(&val_bytes(arg(a, 0)?, "compress.zstd_decompress")?, usize::MAX)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "compress",
        name: "zstd_decompress_max",
        arity: 2,
        symbol: "lumen_compress_zstd_decompress_max",
        eval: |a| {
            let max = max_bytes(arg(a, 1)?, "compress.zstd_decompress_max")?;
            crate::stdlib_l2::zstd_decompress(&val_bytes(arg(a, 0)?, "compress.zstd_decompress_max")?, max)
                .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "sha1",
        arity: 1,
        symbol: "lumen_crypto_sha1",
        eval: |a| Ok(str_val(crate::stdlib_l2::crypto_sha1_hex(&val_bytes(arg(a, 0)?, "crypto.sha1")?))),
    },
    ModuleFn {
        module: "crypto",
        name: "sha512",
        arity: 1,
        symbol: "lumen_crypto_sha512",
        eval: |a| {
            Ok(str_val(crate::stdlib_l2::crypto_sha512_hex(&val_bytes(
                arg(a, 0)?,
                "crypto.sha512",
            )?)))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "blake3",
        arity: 1,
        symbol: "lumen_crypto_blake3",
        eval: |a| {
            Ok(str_val(crate::stdlib_l2::crypto_blake3_hex(&val_bytes(
                arg(a, 0)?,
                "crypto.blake3",
            )?)))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "hkdf_sha256",
        arity: 4,
        symbol: "lumen_crypto_hkdf_sha256",
        eval: |a| {
            let ikm = val_bytes(arg(a, 0)?, "crypto.hkdf_sha256")?;
            let salt = val_bytes(arg(a, 1)?, "crypto.hkdf_sha256")?;
            let info = val_bytes(arg(a, 2)?, "crypto.hkdf_sha256")?;
            // RFC 5869: at most 255 blocks of 32 bytes.
            let length = int_of(arg(a, 3)?).max(0);
            if length > 255 * 32 {
                return Err("crypto.hkdf_sha256: the length must be at most 8160 bytes".into());
            }
            Ok(byte_list(crate::stdlib_l2::hkdf_sha256(
                &ikm,
                &salt,
                &info,
                length as usize,
            )))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "pbkdf2_sha256",
        arity: 4,
        symbol: "lumen_crypto_pbkdf2_sha256",
        eval: |a| {
            let password = val_bytes(arg(a, 0)?, "crypto.pbkdf2_sha256")?;
            let salt = val_bytes(arg(a, 1)?, "crypto.pbkdf2_sha256")?;
            let rounds = int_of(arg(a, 2)?).max(1);
            let length = int_of(arg(a, 3)?).max(0);
            if length > 1 << 20 {
                return Err("crypto.pbkdf2_sha256: the length must be at most 1048576 bytes".into());
            }
            if rounds.saturating_mul((length + 31) / 32) > 20_000_000 {
                return Err("crypto.pbkdf2_sha256: too much work: the rounds times the length in blocks of 32 bytes must be at most 20000000".into());
            }
            Ok(byte_list(crate::stdlib_l2::pbkdf2_sha256(
                &password,
                &salt,
                rounds.min(u32::MAX as i64) as u32,
                length as usize,
            )))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "argon2id",
        arity: 5,
        symbol: "lumen_crypto_argon2id",
        eval: |a| {
            let password = val_bytes(arg(a, 0)?, "crypto.argon2id")?;
            let salt = val_bytes(arg(a, 1)?, "crypto.argon2id")?;
            let memory = int_of(arg(a, 2)?).max(8);
            let rounds = int_of(arg(a, 3)?).max(1);
            // 2 GiB is the larger of the two settings that RFC 9106 advises.
            if memory > 1 << 21 {
                return Err("crypto.argon2id: the memory must be at most 2097152 KiB".into());
            }
            if rounds.saturating_mul(memory) > 1 << 23 {
                return Err("crypto.argon2id: too much work: the memory in KiB times the rounds must be at most 8388608".into());
            }
            Ok(byte_list(crate::stdlib_l2::argon2id(
                &password,
                &salt,
                memory as u32,
                rounds as u32,
                int_of(arg(a, 4)?).max(4) as usize,
            )))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "aes_gcm_encrypt",
        arity: 4,
        symbol: "lumen_crypto_aes_gcm_encrypt",
        eval: |a| {
            crate::stdlib_l2::aes_gcm_encrypt(
                &val_bytes(arg(a, 0)?, "crypto.aes_gcm")?,
                &val_bytes(arg(a, 1)?, "crypto.aes_gcm")?,
                &val_bytes(arg(a, 2)?, "crypto.aes_gcm")?,
                &val_bytes(arg(a, 3)?, "crypto.aes_gcm")?,
            )
            .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "aes_gcm_decrypt",
        arity: 4,
        symbol: "lumen_crypto_aes_gcm_decrypt",
        eval: |a| {
            Ok(
                match crate::stdlib_l2::aes_gcm_decrypt(
                    &val_bytes(arg(a, 0)?, "crypto.aes_gcm")?,
                    &val_bytes(arg(a, 1)?, "crypto.aes_gcm")?,
                    &val_bytes(arg(a, 2)?, "crypto.aes_gcm")?,
                    &val_bytes(arg(a, 3)?, "crypto.aes_gcm")?,
                )? {
                    Some(v) => list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()),
                    None => Value::Nil,
                },
            )
        },
    },
    ModuleFn {
        module: "crypto",
        name: "chacha20_poly1305_encrypt",
        arity: 4,
        symbol: "lumen_crypto_chacha20_poly1305_encrypt",
        eval: |a| {
            crate::stdlib_l2::chacha20_poly1305_encrypt(
                &val_bytes(arg(a, 0)?, "crypto.chacha20")?,
                &val_bytes(arg(a, 1)?, "crypto.chacha20")?,
                &val_bytes(arg(a, 2)?, "crypto.chacha20")?,
                &val_bytes(arg(a, 3)?, "crypto.chacha20")?,
            )
            .map(|v| list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "chacha20_poly1305_decrypt",
        arity: 4,
        symbol: "lumen_crypto_chacha20_poly1305_decrypt",
        eval: |a| {
            Ok(
                match crate::stdlib_l2::chacha20_poly1305_decrypt(
                    &val_bytes(arg(a, 0)?, "crypto.chacha20")?,
                    &val_bytes(arg(a, 1)?, "crypto.chacha20")?,
                    &val_bytes(arg(a, 2)?, "crypto.chacha20")?,
                    &val_bytes(arg(a, 3)?, "crypto.chacha20")?,
                )? {
                    Some(v) => list_val(v.into_iter().map(|b| Value::Int(b as i64)).collect()),
                    None => Value::Nil,
                },
            )
        },
    },
    ModuleFn {
        module: "crypto",
        name: "x25519_keypair",
        arity: 0,
        symbol: "lumen_crypto_x25519_keypair",
        eval: |_| {
            let mut sk = [0u8; 32];
            fill_csprng(&mut sk)?;
            sk[0] &= 248;
            sk[31] = (sk[31] & 127) | 64;
            let mut bp = [0u8; 32];
            bp[0] = 9;
            let pk = crate::stdlib_l2::x25519_scalarmult(&sk, &bp);
            let mut m = crate::interp::LumenMap::default();
            m.set(
                str_val("public"),
                list_val(pk.iter().map(|&b| Value::Int(b as i64)).collect()),
            );
            m.set(
                str_val("secret"),
                list_val(sk.iter().map(|&b| Value::Int(b as i64)).collect()),
            );
            Ok(Value::new_map(m))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "x25519_shared",
        arity: 2,
        symbol: "lumen_crypto_x25519_shared",
        eval: |a| {
            let sk = val_bytes(arg(a, 0)?, "crypto.x25519_shared")?;
            let pk = val_bytes(arg(a, 1)?, "crypto.x25519_shared")?;
            if sk.len() != 32 || pk.len() != 32 {
                return Err("crypto.x25519_shared: keys must be 32 bytes".into());
            }
            let sh = crate::stdlib_l2::x25519_scalarmult(
                &sk.try_into().unwrap(),
                &pk.try_into().unwrap(),
            );
            Ok(list_val(sh.iter().map(|&b| Value::Int(b as i64)).collect()))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "ed25519_keypair",
        arity: 0,
        symbol: "lumen_crypto_ed25519_keypair",
        eval: |_| {
            let mut seed = [0u8; 32];
            fill_csprng(&mut seed)?;
            let (pk, sk) = crate::stdlib_l2::ed25519_keypair_from_seed(&seed);
            let mut m = crate::interp::LumenMap::default();
            m.set(
                str_val("public"),
                list_val(pk.iter().map(|&b| Value::Int(b as i64)).collect()),
            );
            m.set(
                str_val("secret"),
                list_val(sk.iter().map(|&b| Value::Int(b as i64)).collect()),
            );
            Ok(Value::new_map(m))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "ed25519_sign",
        arity: 2,
        symbol: "lumen_crypto_ed25519_sign",
        eval: |a| {
            let sk = val_bytes(arg(a, 0)?, "crypto.ed25519_sign")?;
            let msg = val_bytes(arg(a, 1)?, "crypto.ed25519_sign")?;
            let sig = crate::stdlib_l2::ed25519_sign(&sk, &msg)?;
            Ok(list_val(
                sig.iter().map(|&b| Value::Int(b as i64)).collect(),
            ))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "ed25519_verify",
        arity: 3,
        symbol: "lumen_crypto_ed25519_verify",
        eval: |a| {
            let pk = val_bytes(arg(a, 0)?, "crypto.ed25519_verify")?;
            let msg = val_bytes(arg(a, 1)?, "crypto.ed25519_verify")?;
            let sig = val_bytes(arg(a, 2)?, "crypto.ed25519_verify")?;
            Ok(Value::Bool(crate::stdlib_l2::ed25519_verify(
                &pk, &msg, &sig,
            )))
        },
    },
    ModuleFn {
        module: "crypto",
        name: "zeroize",
        arity: 1,
        symbol: "lumen_crypto_zeroize",
        eval: |a| {
            match arg(a, 0)? {
                Value::List(xs) => {
                    for e in xs.borrow_mut().iter_mut() {
                        *e = Value::Int(0);
                    }
                }
                Value::CBuf(b) => {
                    for x in b.borrow_mut().iter_mut() {
                        *x = 0;
                    }
                }
                _ => {}
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "datetime",
        name: "now_utc",
        arity: 0,
        symbol: "lumen_datetime_now_utc",
        eval: |_| Ok(Value::Int(crate::stdlib_l2::dt_now_utc())),
    },
    ModuleFn {
        module: "datetime",
        name: "now_ms",
        arity: 0,
        symbol: "lumen_datetime_now_ms",
        eval: |_| Ok(Value::Int(crate::stdlib_l2::dt_now_ms())),
    },
    ModuleFn {
        module: "datetime",
        name: "monotonic_ns",
        arity: 0,
        symbol: "lumen_datetime_monotonic_ns",
        eval: |_| Ok(Value::Int(crate::stdlib_l2::dt_monotonic_ns())),
    },
    ModuleFn {
        module: "datetime",
        name: "format",
        arity: 2,
        symbol: "lumen_datetime_format",
        eval: |a| {
            let format = if is_given(a, 1) { byte_chars_arg(a, 1)? } else { String::new() };
            Ok(chars_val(crate::stdlib_l2::dt_format(int_of(arg(a, 0)?), &format)))
        },
    },
    ModuleFn {
        module: "datetime",
        name: "parse",
        arity: 1,
        symbol: "lumen_datetime_parse",
        eval: |a| match a.get(1) {
            Some(_) => crate::stdlib_l2::dt_parse_format(&data_arg(a, 0)?, &data_arg(a, 1)?),
            None => Ok(crate::stdlib_l2::dt_parse(&data_arg(a, 0)?)),
        },
    },
    ModuleFn {
        module: "datetime",
        name: "parts",
        arity: 1,
        symbol: "lumen_datetime_parts",
        eval: |a| Ok(crate::stdlib_l2::dt_parts(int_of(arg(a, 0)?))),
    },
    ModuleFn {
        module: "datetime",
        name: "from_parts",
        arity: 6,
        symbol: "lumen_datetime_from_parts",
        eval: |a| {
            crate::stdlib_l2::dt_from_parts(
                int_of(arg(a, 0)?),
                int_of(arg(a, 1)?),
                int_of(arg(a, 2)?),
                int_of(arg(a, 3)?),
                int_of(arg(a, 4)?),
                int_of(arg(a, 5)?),
            )
            .map(Value::Int)
            .ok_or_else(|| "datetime.from_parts: value out of range".into())
        },
    },
    ModuleFn {
        module: "datetime",
        name: "tz_offset",
        arity: 0,
        symbol: "lumen_datetime_tz_offset",
        eval: |_| Ok(Value::Int(crate::stdlib_l2::dt_tz_offset())),
    },
    ModuleFn {
        module: "math",
        name: "erf",
        arity: 1,
        symbol: "lumen_math_erf",
        eval: |a| Ok(Value::Float(crate::stdlib_l2::math_erf(math_arg(a, 0, "math.erf")?))),
    },
    ModuleFn {
        module: "math",
        name: "erfc",
        arity: 1,
        symbol: "lumen_math_erfc",
        eval: |a| Ok(Value::Float(crate::stdlib_l2::math_erfc(math_arg(a, 0, "math.erfc")?))),
    },
    ModuleFn {
        module: "math",
        name: "tgamma",
        arity: 1,
        symbol: "lumen_math_tgamma",
        eval: |a| {
            Ok(Value::Float(crate::stdlib_l2::math_tgamma(math_arg(a, 0, "math.tgamma")?)))
        },
    },
    ModuleFn {
        module: "math",
        name: "lgamma",
        arity: 1,
        symbol: "lumen_math_lgamma",
        eval: |a| {
            Ok(Value::Float(crate::stdlib_l2::math_lgamma(math_arg(a, 0, "math.lgamma")?)))
        },
    },
    ModuleFn {
        module: "math",
        name: "complex",
        arity: 2,
        symbol: "lumen_math_complex",
        eval: |a| {
            Ok(list_val(vec![
                Value::Float(math_arg(a, 0, "math.complex")?),
                Value::Float(math_arg(a, 1, "math.complex")?),
            ]))
        },
    },
    ModuleFn {
        module: "math",
        name: "c_add",
        arity: 2,
        symbol: "lumen_math_c_add",
        eval: |a| crate::stdlib_l2::math_complex_op(0, a),
    },
    ModuleFn {
        module: "math",
        name: "c_sub",
        arity: 2,
        symbol: "lumen_math_c_sub",
        eval: |a| crate::stdlib_l2::math_complex_op(1, a),
    },
    ModuleFn {
        module: "math",
        name: "c_mul",
        arity: 2,
        symbol: "lumen_math_c_mul",
        eval: |a| crate::stdlib_l2::math_complex_op(2, a),
    },
    ModuleFn {
        module: "math",
        name: "c_div",
        arity: 2,
        symbol: "lumen_math_c_div",
        eval: |a| crate::stdlib_l2::math_complex_op(3, a),
    },
    ModuleFn {
        module: "math",
        name: "c_abs",
        arity: 1,
        symbol: "lumen_math_c_abs",
        eval: |a| crate::stdlib_l2::math_complex_op(4, a),
    },
    ModuleFn {
        module: "math",
        name: "mean",
        arity: 1,
        symbol: "lumen_math_mean",
        eval: |a| crate::stdlib_l2::math_stats_op(0, a),
    },
    ModuleFn {
        module: "math",
        name: "median",
        arity: 1,
        symbol: "lumen_math_median",
        eval: |a| crate::stdlib_l2::math_stats_op(1, a),
    },
    ModuleFn {
        module: "math",
        name: "variance",
        arity: 1,
        symbol: "lumen_math_variance",
        eval: |a| crate::stdlib_l2::math_stats_op(2, a),
    },
    ModuleFn {
        module: "math",
        name: "stdev",
        arity: 1,
        symbol: "lumen_math_stdev",
        eval: |a| crate::stdlib_l2::math_stats_op(3, a),
    },
    ModuleFn {
        module: "log",
        name: "set_level",
        arity: 1,
        symbol: "lumen_log_set_level",
        eval: |a| {
            crate::stdlib_l2::log_set_level(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "log",
        name: "debug",
        arity: 1,
        symbol: "lumen_log_debug",
        eval: |a| {
            crate::stdlib_l2::log_emit(0, "DEBUG", &str_arg(a, 0)?);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "log",
        name: "info",
        arity: 1,
        symbol: "lumen_log_info",
        eval: |a| {
            crate::stdlib_l2::log_emit(1, "INFO", &str_arg(a, 0)?);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "log",
        name: "warn",
        arity: 1,
        symbol: "lumen_log_warn",
        eval: |a| {
            crate::stdlib_l2::log_emit(2, "WARN", &str_arg(a, 0)?);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "log",
        name: "error",
        arity: 1,
        symbol: "lumen_log_error",
        eval: |a| {
            crate::stdlib_l2::log_emit(3, "ERROR", &str_arg(a, 0)?);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "cli",
        name: "parse",
        arity: 2,
        symbol: "lumen_cli_parse",
        eval: |a| crate::stdlib_l2::cli_parse(arg(a, 0)?, arg(a, 1)?),
    },
    ModuleFn {
        module: "cli",
        name: "args",
        arity: 0,
        symbol: "lumen_cli_args",
        eval: |_| Ok(list_val(std::env::args().map(str_val).collect())),
    },
    ModuleFn {
        module: "uuid",
        name: "v4",
        arity: 0,
        symbol: "lumen_uuid_v4",
        eval: |_| crate::stdlib_l2::uuid_v4().map(str_val),
    },
    ModuleFn {
        module: "uuid",
        name: "v7",
        arity: 0,
        symbol: "lumen_uuid_v7",
        eval: |_| crate::stdlib_l2::uuid_v7().map(str_val),
    },
    ModuleFn {
        module: "uuid",
        name: "is_valid",
        arity: 1,
        symbol: "lumen_uuid_is_valid",
        eval: |a| Ok(Value::Bool(crate::stdlib_l2::uuid_is_valid(&str_arg(a, 0)?))),
    },
];
