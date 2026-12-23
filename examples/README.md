# Examples

Every program here is built by the tests, and every one that can run without
you is also run. `tests/examples.py` fails if a program has no test or is not on
this page.

Run a file with `lumen run`, or build a native program with `lumen build`:

```
lumen run examples/01_hello.lm
lumen build examples/01_hello.lm -o hello
```

Where an example runs:

- **All**: any system that Lumen supports. The tests run on Windows and Linux,
  not yet on macOS.
- **Windows** or **Linux**: it calls libraries of that system.
- **QEMU**: it is a kernel that boots in an emulator.

## The language, one topic at a time

These run on all systems, and print the same on every engine.

| Example | Topic |
| --- | --- |
| [01_hello.lm](01_hello.lm) | Print a line |
| [02_variables.lm](02_variables.lm) | Variables and value types |
| [03_control_flow.lm](03_control_flow.lm) | `if`, `while`, `for`, `break`, `continue` |
| [04_operators.lm](04_operators.lm) | Operators |
| [05_strings.lm](05_strings.lm) | Strings and their methods |
| [06_lists.lm](06_lists.lm) | Lists: methods, slices, comprehensions |
| [07_maps.lm](07_maps.lm) | Maps |
| [08_functions.lm](08_functions.lm) | Functions, closures, recursion |
| [09_structs.lm](09_structs.lm) | Structs and methods |
| [10_errors.lm](10_errors.lm) | `try`, `catch`, `raise` |
| [11_uncaught.lm](11_uncaught.lm) | What an uncaught error prints. It exits with status 1 on purpose |
| [12_modules.lm](12_modules.lm) | A program in more than one file |
| [20_defaults.lm](20_defaults.lm) | Default arguments |
| [21_maps.lm](21_maps.lm) | Map order, lookup, removal, iteration |
| [22_numkeys.lm](22_numkeys.lm) | `1` and `1.0` are the same map key |
| [40_str_methods.lm](40_str_methods.lm) | More string methods |
| [41_match.lm](41_match.lm) | `match` |
| [42_destructure.lm](42_destructure.lm) | Several names from one value |
| [43_enum.lm](43_enum.lm) | Enums |
| [44_map_items.lm](44_map_items.lm) | Keys and values together in a loop |
| [project/](project/main.lm) | A small project with modules |
| [relimports/](relimports/main.lm) | Imports relative to the file |

## The standard library

| Example | Topic | Runs on |
| --- | --- | --- |
| [13_math.lm](13_math.lm) | `math` | All |
| [14_data.lm](14_data.lm) | `rand`, `json`, `time` | All |
| [15_system.lm](15_system.lm) | `os`: arguments, commands, exit status | All |
| [16_files.lm](16_files.lm) | Files and folders | All |
| [19_net.lm](19_net.lm) | TCP and UDP sockets | All |

## Fast code

| Example | What the compiler does with it | Runs on |
| --- | --- | --- |
| [23_optfix.lm](23_optfix.lm) | Inlines and folds nested calls to a constant | All |
| [24_intlist.lm](24_intlist.lm) | Reads and writes integer lists without boxing | All |
| [25_intaccum.lm](25_intaccum.lm) | Keeps a running total in a register | All |
| [26_modpow2.lm](26_modpow2.lm) | Turns `x % 8` into a mask | All |
| [lua_vm_mini.lm](lua_vm_mini.lm) | A bytecode interpreter with an arena, `@nogc`, `f16` and `bf16` | All, not with `--backend asm` |
| [stocksim/](stocksim/main.lm) | A market simulation in several modules | All |

## Machine learning

| Example | What it shows | Runs on |
| --- | --- | --- |
| [neuralnet/](neuralnet/main.lm) | Trains a network from nothing: XOR, then digits with noise | All |
| [transformer_layer.lm](transformer_layer.lm) | A transformer layer from matrices, generics and operators | All |
| [flash_attention_rope.lm](flash_attention_rope.lm) | Attention with rotary positions, and a `@gpu` kernel | All with `lumen run`. A build needs a clang with NVPTX |

## C libraries and system interfaces

| Example | What it shows | Runs on |
| --- | --- | --- |
| [17_ffi_float.lm](17_ffi_float.lm) | Call C functions with floats | Windows |
| [17_ffi_linux.lm](17_ffi_linux.lm) | The same with `libm.so.6` | Linux |
| [18_cbuf.lm](18_cbuf.lm) | C buffers, structs and out-parameters | All |
| [callback/](callback/callback_demo.lm) | C calls a Lumen function | Windows |
| [com/](com/com_demo.lm) | Methods of a COM object | Windows |
| [ffi/](ffi/README.md) | Every C type, and the error for each wrong use | Windows, Linux |

## Windows on the screen

| Example | What it shows | Runs on |
| --- | --- | --- |
| [win32ui/](win32ui/demo.lm) | Message boxes | Windows |
| [DirectX/](DirectX/d2d_demo.lm) | Drawing with Direct2D | Windows |
| [desktop/](desktop/README.md) | A notes program with menus, dialogs and timers | Windows, Linux with GTK 4 (the tests do not run the GTK programs) |
| [dodge/](dodge/README.md) | A game, and its score server | Game: Windows. Server: all |

## Complete programs

| Example | What it shows | Runs on |
| --- | --- | --- |
| [notes/](notes/README.md) | A web service: pages, a JSON API and SQLite | All |
| [database/](database/README.md) | A key-value database that speaks the Redis protocol | All |
| [kernel/](kernel/README.md) | A small kernel: memory, preemptive tasks, files, programs from a disk, a shell | QEMU, x86-64 |

## Programs ported from Python

| Example | What it shows | Runs on |
| --- | --- | --- |
| [ports/json_tool/](ports/json_tool/README.md) | `python -m json.tool`, with its own JSON reader and writer | All |
| [ports/http_server/](ports/http_server/README.md) | The file server of `python -m http.server` | All |
| [ports/report/](ports/report/README.md) | A CSV report: group, sort, mean and median, a table and JSON | All |
