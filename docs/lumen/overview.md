# What Lumen is

Lumen is an indentation-based language for scripts, Windows applications and native libraries. A program can start with a `print` at the top level or define `fn main()`. The Rust interpreter runs `.lm` files directly. On Windows x86-64, either native backend can compile a hosted program into an executable that includes Lumen’s C runtime.

## A first program

Save this as `sum.lm`. The upper bound of `1..101` is exclusive, so the loop visits the integers 1 through 100.

```lumen
fn main():
    let total = 0
    for i in 1..101:
        total += i
    print(f"1 + 2 + ... + 100 = {total}")
```

```powershell
lumen run sum.lm
```

The program prints `1 + 2 + ... + 100 = 5050`. For instructions to install the compiler, build an executable or start the REPL, see [Running and building a program](running.md).

## Choosing an execution path

| What you want to do | Where to start |
|---|---|
| Write a script with lists, maps, structs, pattern matching or closures | [Language basics](../syntax/basics.md) |
| Compare interpreted output with a Windows executable | [The interpreter and native backends](two-backends.md) |
| Call a Windows API or draw with Direct2D | [Calling C libraries](ffi.md) and the [Dodge game](../../examples/dodge/README.md) |
| Call Lumen from C | [Building and calling a Windows library](dlls.md) |
| Compile a small program without the hosted runtime | [Freestanding kernels and driver images](drivers-and-kernels.md) |

The hosted engines share a parser, import resolver and closure-lifting pass. Core behavior such as 64-bit integers, their overflow error and insertion order in maps is intended to agree across them. Tests compare standard output from deterministic programs. OS calls, native callbacks and freestanding code have their own execution requirements. [Current limitations](limitations.md)
