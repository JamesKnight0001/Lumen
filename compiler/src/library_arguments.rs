//! What the functions of the library take, for one error on every engine if a
//! program gives a value of another kind: `fs.write_text() takes a string, got
//! nil`.
//!
//! The interpreter and the VM check the arguments with `check`. The native
//! generators call `lumen_types_argument` (`runtime/lumen_rt/contracts.c`) for
//! each letter that `native` gives. Functions that are not here take any value,
//! or say in their own way what they need, the same on every engine.

use crate::ast::Expr;
use crate::interp::{kind_name, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

/// A letter for each argument, see `describe`. `.` is any value, or one that
/// the function checks.
const TAKES: &[(&str, &str)] = &[
    ("bits", "popcount:c bit_len:c get:cc set:cc clear:cc toggle:cc clz32:c ctz32:c rotl32:cc rotr32:cc bswap32:c \
              u64_to_f64:c f64_from_parts:cc u32_to_f32:c f16_to_f32:c bf16_to_f32:c"),
    ("bytes", "from_str:s from_hex:s b64_decode:s b64_decode_bytes:s pack_u32_le:c pack_u32_be:c unpack_u32_le:.c \
               unpack_u32_be:.c"),
    ("cli", "parse:.o"),
    ("compress", "zstd_compress:.c"),
    ("crypto", "hkdf_sha256:...c pbkdf2_sha256:..cc argon2id:..ccc random_bytes:c random_hex:c zeroize:z"),
    ("datetime", "format:cp parse:ss parts:c from_parts:cccccc"),
    ("encoding", "b64url_decode:s csv_parse:s toml_parse:s yaml_parse:s"),
    ("fs", "read_text:s read_bytes:s write_text:ss write_bytes:s. append_text:ss exists:s is_file:s is_dir:s size:s \
            stat:s mkdir_all:s remove:s remove_all:s copy:ss rename:ss list:s walk:s glob:s mkstemp:s symlink:ss \
            readlink:s chmod:si sync_dir:s flock:hb try_flock:hb"),
    ("gpu", "device_name:i init:i set_device:i alloc:i alloc_managed:i alloc_pinned:i free:h free_pinned:i buf_ptr:h \
             copy_h2d:hii copy_d2h:ihi copy_h2d_async:hii copy_d2h_async:ihi copy_d2d_async:hhi memset:hii arg_buf:h \
             arg_i32:i arg_i64:i arg_f32:n arg_f64:n set_shared_mem:i load_ptx:s set_module:h unload_module:h \
             set_stream:h stream_destroy:h stream_sync:h event_destroy:h event_record:h event_sync:h \
             event_elapsed_ms:hh graph_destroy:h graph_launch:h"),
    ("http", "url_encode:s url_decode:s server_accept:h server_next:h server_respond:hcm. server_close:h"),
    ("io", "read:hi read_bytes:hi stdin_read:i signal_trap:i signal_poll:i"),
    ("json", "parse:s parse_result:s pretty:.c"),
    ("log", "set_level:c debug:s info:s warn:s error:s"),
    ("net", "accept:h send:hs recv:hc recvfrom:hc close:h shutdown:hc set_timeout:hc set_blocking:hf set_opt:hs. \
             poll:hc poll_many:lc local_port:h peer_addr:h unix_listen:s unix_connect:s tls_send:hs tls_recv:hc \
             tls_close:h"),
    ("os", "read:s write:ss append:ss exists:s is_file:s is_dir:s remove:s rmdir:s rename:ss mkdir:s listdir:s \
            chdir:s getenv:s setenv:ss system:s exec:s"),
    ("parallel", "for_range:iiw. set_threads:i"),
    ("path", "join:ss dirname:s basename:s stem:s ext:s with_ext:ss normalize:s is_abs:s abs:s"),
    ("proc", "run:sl output:sl shell:s which:s spawn:sl write_stdin:h. close_stdin:h read_stdout:hi read_stderr:hi \
              try_wait:h wait:h kill:h"),
    ("rand", "seed:c int:cc"),
    ("regex", "is_valid:s is_match:ss find:ss find_all:ss captures:ss replace:sss replace_all:sss split:ss compile:s \
               compile_flags:ss match_compiled:.s find_compiled:.s captures_compiled:.s replace_compiled:.ss"),
    ("sqlite", "open:s exec:hs exec_params:hsl error:h close:h"),
    ("sync", "barrier_new:i channel_new:i"),
    ("tensor", "zeros:cc ones:cc full:cc. from_list:ccl get:.cc set:.cc. nd_zeros:ls nd_ones:ls nd_from_list:lsl \
                nd_shape:t nd_ndim:t nd_dtype:t nd_numel:t nd_to_list:t nd_free:t nd_reshape:tl nd_transpose:tl \
                nd_slice:tiii nd_cast:ts nd_add:tt nd_sub:tt nd_mul:tt nd_div:tt nd_exp:t nd_log:t nd_relu:t \
                nd_softmax:t nd_sum:t nd_mean:t nd_matmul:tt nd_set_requires_grad:tf nd_requires_grad:t nd_backward:t \
                nd_grad:t nd_zero_grad:t"),
    ("thread", "join:h detach:h"),
    ("time", "format:n"),
    ("url", "encode:s decode:s query_parse:s"),
    ("uuid", "is_valid:s"),
    ("ws", "accept:h send_text:hs send_binary:h. recv:h close:h"),
];

/// Modules whose functions are used in short loops: their C code checks.
const CHECKED_IN_C: &[&str] = &["bits"];

/// The letters for a function, if it is in the table.
pub(crate) fn letters(module: &str, name: &str) -> Option<&'static str> {
    static INDEX: OnceLock<HashMap<(&'static str, &'static str), &'static str>> = OnceLock::new();
    let index = INDEX.get_or_init(|| {
        let functions = |(module, list): &(&'static str, &'static str)| {
            let module = *module;
            list.split_whitespace().filter_map(move |f| f.split_once(':').map(|(name, takes)| ((module, name), takes)))
        };
        TAKES.iter().flat_map(functions).collect()
    });
    index.get(&(module, name)).copied()
}

/// What a letter stands for. `argument_kind` in the C runtime says the same.
fn describe(letter: u8) -> &'static str {
    match letter {
        b's' | b'p' => "a string",
        b'i' | b'c' => "an int",
        b'n' => "a number",
        b'b' | b'f' => "a bool",
        b'l' => "a list",
        b'm' | b'o' => "a map",
        b'w' => "a function",
        b'h' => "a handle",
        b't' => "a tensor",
        b'z' => "a list or a byte buffer",
        _ => "a value",
    }
}

fn fits(letter: u8, v: &Value) -> bool {
    match letter {
        b's' => matches!(v, Value::Str(_)),
        // Text that a program may leave out.
        b'p' => matches!(v, Value::Str(_) | Value::Nil),
        // Handles are ints, which the function looks up.
        b'i' | b'h' | b't' => matches!(v, Value::Int(_)),
        // Some functions cut a float in place of an int toward zero.
        b'n' | b'c' => matches!(v, Value::Int(_) | Value::Float(_)),
        b'b' => matches!(v, Value::Bool(_)),
        // `net.set_blocking(s, 0)` and such have always worked.
        b'f' => matches!(v, Value::Bool(_) | Value::Int(_)),
        b'l' => matches!(v, Value::List(_)),
        b'm' => matches!(v, Value::Map(_)),
        // A list of the flags is a short form of the map of `cli.parse`.
        b'o' => matches!(v, Value::Map(_) | Value::List(_)),
        // Or the address of a native function.
        b'w' => matches!(v, Value::Func(..) | Value::Int(_)),
        b'z' => matches!(v, Value::List(_) | Value::CBuf(_)),
        _ => true,
    }
}

/// Checks the arguments of `module.name`, whose letters are `letters`.
pub(crate) fn check_letters(letters: &str, module: &str, name: &str, args: &[Value]) -> Result<(), String> {
    match letters.bytes().zip(args).find(|(letter, v)| !fits(*letter, v)) {
        None => Ok(()),
        Some((letter, v)) => Err(format!("{module}.{name}() takes {}, got {}", describe(letter), kind_name(v))),
    }
}

pub(crate) fn check(module: &str, name: &str, args: &[Value]) -> Result<(), String> {
    letters(module, name).map_or(Ok(()), |letters| check_letters(letters, module, name, args))
}

type RangeCall<'a> = (&'a crate::ast::FnDef, &'a std::rc::Rc<Vec<Value>>, Vec<Value>);

/// The one call of its function that `parallel.for_range` is in the
/// interpreters, for arguments that passed `check`; none for an empty range.
pub(crate) fn for_range_call(args: &[Value]) -> Result<Option<RangeCall<'_>>, String> {
    let [Value::Int(start), Value::Int(end), function, context] = args else { return Ok(None) };
    let Value::Func(def, captured) = function else {
        // As in runtime/lumen_rt/parallel.c: no function has such an address.
        if !matches!(function, Value::Int(at) if (1 << 16..1 << 47).contains(at)) {
            return Err("parallel.for_range: the worker must be a function".into());
        }
        return Err("parallel.for_range: raw function pointers require native compilation".into());
    };
    if start >= end {
        return Ok(None);
    }
    let mut call = vec![Value::Int(*start), Value::Int(*end)];
    if def.params.len().saturating_sub(captured.len()) >= 3 {
        call.push(context.clone());
    }
    Ok(Some((def, captured, call)))
}

/// The arguments that generated code has to check: the place and the letter.
/// The type of a literal is known.
pub(crate) fn native(module: &str, name: &str, args: &[Expr]) -> Vec<(usize, u8)> {
    if CHECKED_IN_C.contains(&module) {
        return Vec::new();
    }
    let letters = letters(module, name).unwrap_or_default();
    let is_right = |letter: u8, arg: &Expr| match arg {
        Expr::Int(_) => matches!(letter, b'i' | b'c' | b'h' | b't' | b'n' | b'w' | b'f'),
        Expr::Str(_) => matches!(letter, b's' | b'p'),
        Expr::Bool(_) => matches!(letter, b'b' | b'f'),
        _ => false,
    };
    let to_check = |(_, (letter, arg)): &(usize, (u8, &Expr))| *letter != b'.' && !is_right(*letter, arg);
    letters.bytes().zip(args).enumerate().filter(to_check).map(|(at, (letter, _))| (at, letter)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_names_functions_with_their_number_of_arguments() {
        for (module, list) in TAKES {
            for function in list.split_whitespace() {
                let (name, takes) = function.split_once(':').unwrap();
                let known = crate::builtins::lookup(module, name).unwrap_or_else(|| panic!("no {module}.{name}"));
                assert!(
                    crate::builtins::accepts_arity(module, name, known.arity, takes.len()),
                    "{module}.{name} has {} arguments, not {}",
                    known.arity,
                    takes.len()
                );
            }
        }
    }
}
