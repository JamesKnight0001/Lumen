//! Builtin table: io, and more of fs, os and proc.
use super::*;

pub(super) const TABLE: &[ModuleFn] = &[
    // ---- io.* ---------------------------------------------------------------
    ModuleFn {
        module: "io",
        name: "open",
        arity: 2,
        symbol: "lumen_io_open",
        eval: |a| {
            let path = str_arg(a, 0)?;
            let mode = io_mode(&str_arg(a, 1).unwrap_or_default())?;
            Ok(Value::Int(l1_io_open(&path, &mode)))
        },
    },
    ModuleFn {
        module: "io",
        name: "read",
        arity: 2,
        symbol: "lumen_io_read",
        eval: |a| l1_io_read(io_id(arg(a, 0)?)?, want_int(arg(a, 1)?, "io.read: count")?),
    },
    ModuleFn {
        module: "io",
        name: "read_bytes",
        arity: 2,
        symbol: "lumen_io_read_bytes",
        eval: |a| l1_io_read_bytes(io_id(arg(a, 0)?)?, want_int(arg(a, 1)?, "io.read_bytes: count")?),
    },
    ModuleFn {
        module: "io",
        name: "read_line",
        arity: 1,
        symbol: "lumen_io_read_line",
        eval: |a| l1_io_read_line(io_id(arg(a, 0)?)?),
    },
    ModuleFn {
        module: "io",
        name: "read_all",
        arity: 1,
        symbol: "lumen_io_read_all",
        eval: |a| l1_io_read_all(io_id(arg(a, 0)?)?),
    },
    ModuleFn {
        module: "io",
        name: "write",
        arity: 2,
        symbol: "lumen_io_write",
        eval: |a| {
            let id = io_id(arg(a, 0)?)?;
            l1_io_op(id, |_| ())?;
            l1_io_write(id, &val_bytes(arg(a, 1)?, "io.write")?)
        },
    },
    ModuleFn {
        module: "io",
        name: "seek",
        arity: 3,
        symbol: "lumen_io_seek",
        eval: |a| l1_io_seek(
            io_id(arg(a, 0)?)?,
            want_int(arg(a, 1)?, "io.seek: offset")?,
            want_int(arg(a, 2)?, "io.seek: whence")?,
        ),
    },
    ModuleFn {
        module: "io",
        name: "tell",
        arity: 1,
        symbol: "lumen_io_tell",
        eval: |a| l1_io_tell(io_id(arg(a, 0)?)?),
    },
    ModuleFn {
        module: "io",
        name: "flush",
        arity: 1,
        symbol: "lumen_io_flush",
        eval: |a| l1_io_flush(io_id(arg(a, 0)?)?),
    },
    ModuleFn {
        module: "io",
        name: "sync",
        arity: 1,
        symbol: "lumen_io_sync",
        eval: |a| l1_io_sync(io_id(arg(a, 0)?)?),
    },
    ModuleFn {
        module: "io",
        name: "close",
        arity: 1,
        symbol: "lumen_io_close",
        eval: |a| {
            l1_io_close(io_id(arg(a, 0)?)?);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "io",
        name: "print",
        arity: 1,
        symbol: "lumen_io_print",
        eval: |a| {
            let Value::Str(s) = arg(a, 0)? else {
                return Err("io.print takes a string; use io.print(str(value))".into());
            };
            crate::lstr::write_stdout(s.as_bytes());
            // The line is not ended, so nothing else would write it out before
            // `os.exit` or a wait for input.
            let _ = std::io::Write::flush(&mut std::io::stdout());
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "io",
        name: "eprint",
        arity: 1,
        symbol: "lumen_io_eprint",
        eval: |a| {
            let _ = std::io::Write::write_all(&mut std::io::stderr(), &shown(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "io",
        name: "eprintln",
        arity: 1,
        symbol: "lumen_io_eprintln",
        eval: |a| {
            let line = [shown(arg(a, 0)?), b"\n".to_vec()].concat();
            let _ = std::io::Write::write_all(&mut std::io::stderr(), &line);
            Ok(Value::Nil)
        },
    },
    // Native stdout is fully buffered when it is a pipe or file; a server that
    // prints its port, or a log line, calls this so a reader sees it now.
    ModuleFn {
        module: "io",
        name: "flush_stdout",
        arity: 0,
        symbol: "lumen_io_flush_stdout",
        eval: |_| {
            use std::io::Write;
            let _ = std::io::stdout().flush();
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "io",
        name: "stdin_read",
        arity: 1,
        symbol: "lumen_io_stdin_read",
        eval: |a| {
            use std::io::Read;
            // All `n` bytes, or what is there at the end of the input: a pipe
            // delivers them in parts.
            let n = want_int(arg(a, 0)?, "io.stdin_read: size")?.max(0) as u64;
            let mut buf = Vec::new();
            buf.try_reserve_exact(n as usize).map_err(|_| "io.stdin_read: the size is too large")?;
            let _ = std::io::stdin().lock().take(n).read_to_end(&mut buf);
            Ok(str_val(&buf))
        },
    },
    ModuleFn {
        module: "io",
        name: "isatty",
        arity: 1,
        symbol: "lumen_io_isatty",
        eval: |a| {
            use std::io::IsTerminal;
            let res = match want_int(arg(a, 0)?, "io.isatty: fd")? {
                0 => std::io::stdin().is_terminal(),
                1 => std::io::stdout().is_terminal(),
                2 => std::io::stderr().is_terminal(),
                _ => false,
            };
            Ok(Value::Bool(res))
        },
    },
    ModuleFn {
        module: "io",
        name: "signal_trap",
        arity: 1,
        symbol: "lumen_io_signal_trap",
        eval: |a| Ok(Value::Bool(l1_sig_trap(want_int(arg(a, 0)?, "io.signal_trap: signal")?))),
    },
    ModuleFn {
        module: "io",
        name: "signal_poll",
        arity: 1,
        symbol: "lumen_io_signal_poll",
        eval: |a| Ok(Value::Bool(l1_sig_poll(want_int(arg(a, 0)?, "io.signal_poll: signal")?))),
    },
    // ---- fs.* extras --------------------------------------------------------
    ModuleFn {
        module: "fs",
        name: "glob",
        arity: 1,
        symbol: "lumen_fs_glob",
        eval: |a| Ok(l1_fs_glob(&str_arg(a, 0)?)),
    },
    ModuleFn {
        module: "fs",
        name: "symlink",
        arity: 2,
        symbol: "lumen_fs_symlink",
        eval: |a| Ok(Value::Bool(l1_fs_symlink(&str_arg(a, 0)?, &str_arg(a, 1)?))),
    },
    ModuleFn {
        module: "fs",
        name: "readlink",
        arity: 1,
        symbol: "lumen_fs_readlink",
        eval: |a| match std::fs::read_link(str_arg(a, 0)?) {
            Ok(p) => Ok(str_val(p.to_string_lossy().into_owned())),
            Err(_) => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "fs",
        name: "stat",
        arity: 1,
        symbol: "lumen_fs_stat",
        eval: |a| Ok(l1_fs_stat(&str_arg(a, 0)?)),
    },
    ModuleFn {
        module: "fs",
        name: "chmod",
        arity: 2,
        symbol: "lumen_fs_chmod",
        eval: |a| Ok(Value::Bool(l1_fs_chmod(&str_arg(a, 0)?, want_int(arg(a, 1)?, "fs.chmod: mode")?))),
    },
    ModuleFn {
        module: "fs",
        name: "mkstemp",
        arity: 1,
        symbol: "lumen_fs_mkstemp",
        eval: |a| Ok(l1_fs_mkstemp(&str_arg(a, 0)?)),
    },
    ModuleFn {
        module: "fs",
        name: "flock",
        arity: 2,
        symbol: "lumen_fs_flock",
        eval: |a| {
            let id = io_id(arg(a, 0)?)?;
            let exclusive = arg(a, 1)?.truthy()?;
            l1_io_flock(id, FileLock::Take { exclusive, wait: true })
        },
    },
    ModuleFn {
        module: "fs",
        name: "try_flock",
        arity: 2,
        symbol: "lumen_fs_try_flock",
        eval: |a| {
            let id = io_id(arg(a, 0)?)?;
            let exclusive = arg(a, 1)?.truthy()?;
            l1_io_flock(id, FileLock::Take { exclusive, wait: false })
        },
    },
    ModuleFn {
        module: "fs",
        name: "funlock",
        arity: 1,
        symbol: "lumen_fs_funlock",
        eval: |a| l1_io_flock(io_id(arg(a, 0)?)?, FileLock::Release),
    },
    // ---- os.* extras --------------------------------------------------------
    ModuleFn {
        module: "os",
        name: "chdir",
        arity: 1,
        symbol: "lumen_os_chdir",
        eval: |a| {
            Ok(Value::Bool(
                std::env::set_current_dir(str_arg(a, 0)?).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "os",
        name: "environ",
        arity: 0,
        symbol: "lumen_os_environ",
        eval: |_| {
            let pairs: Vec<(Value, Value)> = std::env::vars()
                .map(|(k, v)| (str_val(k), str_val(v)))
                .collect();
            Ok(Value::Map(crate::interp::lumen_map(pairs)))
        },
    },
    ModuleFn {
        module: "os",
        name: "homedir",
        arity: 0,
        symbol: "lumen_os_homedir",
        eval: |_| {
            let h = std::env::var("USERPROFILE")
                .or_else(|_| std::env::var("HOME"))
                .unwrap_or_default();
            Ok(str_val(h))
        },
    },
    // ---- proc.* spawn/pipe --------------------------------------------------
    ModuleFn {
        module: "proc",
        name: "spawn",
        arity: 2,
        symbol: "lumen_proc_spawn",
        eval: |a| l1_proc_spawn(&str_arg(a, 0)?, arg(a, 1)?),
    },
    ModuleFn {
        module: "proc",
        name: "write_stdin",
        arity: 2,
        symbol: "lumen_proc_write_stdin",
        eval: |a| {
            l1_proc_write_stdin(
                handle_of(arg(a, 0)?, "proc: invalid handle")?,
                &val_bytes(arg(a, 1)?, "proc.write_stdin")?,
            )
        },
    },
    ModuleFn {
        module: "proc",
        name: "close_stdin",
        arity: 1,
        symbol: "lumen_proc_close_stdin",
        eval: |a| {
            l1_proc_close_stdin(handle_of(arg(a, 0)?, "proc: invalid handle")?)?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "proc",
        name: "read_stdout",
        arity: 2,
        symbol: "lumen_proc_read_stdout",
        eval: |a| l1_proc_read(handle_of(arg(a, 0)?, "proc: invalid handle")?, want_int(arg(a, 1)?, "proc: the size to read")?, false),
    },
    ModuleFn {
        module: "proc",
        name: "read_stderr",
        arity: 2,
        symbol: "lumen_proc_read_stderr",
        eval: |a| l1_proc_read(handle_of(arg(a, 0)?, "proc: invalid handle")?, want_int(arg(a, 1)?, "proc: the size to read")?, true),
    },
    ModuleFn {
        module: "proc",
        name: "try_wait",
        arity: 1,
        symbol: "lumen_proc_try_wait",
        eval: |a| l1_proc_try_wait(handle_of(arg(a, 0)?, "proc: invalid handle")?),
    },
    ModuleFn {
        module: "proc",
        name: "wait",
        arity: 1,
        symbol: "lumen_proc_wait",
        eval: |a| l1_proc_wait(handle_of(arg(a, 0)?, "proc: invalid handle")?),
    },
    ModuleFn {
        module: "proc",
        name: "kill",
        arity: 1,
        symbol: "lumen_proc_kill",
        eval: |a| l1_proc_kill(handle_of(arg(a, 0)?, "proc: invalid handle")?),
    },
];
