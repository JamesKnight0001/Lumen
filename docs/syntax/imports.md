# Imports and multi-file programs

An `import` lets one Lumen file use declarations from another. To run this
example, save both files in the same directory.

## A module

**greet.lm**

```lumen,file: greet.lm
fn greeting(name) = f"Hello, {name}!"
fn shout(text) = text.upper()
```

**main.lm**

```lumen
import greet
print(greet.greeting("Ada"))    # Hello, Ada!
```

Run `lumen run main.lm` in that directory.

## The four ways to import it

| Form | File loaded | Example call |
| --- | --- | --- |
| `import greet` | `greet.lm` | `greet.greeting("Ada")` |
| `import greet as g` | `greet.lm` | `g.greeting("Ada")` |
| `import pkg.util` | `pkg/util.lm` | `util.format_name("Ada")` if the file defines `format_name` |
| `from greet import shout` | `greet.lm` | `shout("ready")` |

One line can name several modules, `import math, json as j`, and several names,
`from greet import shout, greeting`. Names in parentheses may stand on several
lines.

Built-in modules take the same forms:

```lumen
import math as m
from json import parse, stringify as write

print(m.sqrt(9.0))           # 3.0
print(parse("[1, 2]").len())  # 2
print(write({"a": 1}))       # {"a":1}
```

A file or package of the program that has the name of a
[standard module](stdlib.md) hides that module: with a `math.lm` next to
`main.lm`, `import math` in `main.lm` loads the file. Inside `math.lm` itself,
`import math` is the standard module.

A leading dot makes the path relative to the importing file. One dot
starts in that file's directory, and each additional dot goes up one
level. For example, `import .util` loads a sibling and `import ..common`
loads `common.lm` in the parent directory. A relative path must stay
inside the permitted project or package root. For a program that is the folder
of the file that you run, so `..` from a file in that folder is refused. To use
modules of a folder next to it, name that folder as a path dependency in
`lumen.toml` and import `name.file`:

```text
# report/lumen.toml
[dependencies]
json_tool = { path = "../json_tool" }

# report/main.lm
import json_tool.pyjson         # loads ../json_tool/pyjson.lm
```

`from . import helper` loads `helper.lm` as a sibling module. With
`from pkg import sub`, Lumen first looks for `pkg.lm`. If it exists,
its declarations enter the shared namespace. Otherwise Lumen loads
`pkg/sub.lm`, accessible as `sub`.

## Imported declarations and startup

Imports contribute named functions, structs and their methods, top-level
constants, and `extern` declarations. Imported top-level statements, such as
calls and `print`, are skipped. Each imported file is loaded once by resolved
path, even when multiple modules import it.

A function of an imported file can read the file's own top-level variables. The
value of such a variable must come from one `let`, because no other statement of
the file runs:

```lumen
# days.lm
let names = ["Mon", "Tue", "Wed"]

fn day(i):
    return names[i]
```

These variables are private to the file. To share a value, use `pub const`,
`pub static` or a function.

Keep `main` in the entry file. An imported `fn main()` also enters the
combined program and can become its automatic entry point when the entry
file has no `main` of its own. See [program startup](basics.md#main-is-your-entry-point).

## Building a multi-file project

Pass the entry file to either command. The import resolver follows its
dependencies before interpretation or compilation.

```text
lumen run main.lm
lumen build main.lm -o app.exe
```

The examples include a [two-file program](../../examples/12_modules.lm), a
[project with subdirectories](../../examples/project/main.lm), and a
[relative-import example](../../examples/relimports/main.lm) and a
[notes service](../../examples/notes/README.md) made of four packages.

## Scoped module namespaces and visibility (`pub`)

Each imported file gets its own module scope so two independent modules or packages can both define helpers (or even `pub fn parse(...)`) without name collisions:

```lumen
# math_ext.lm
fn scale(x) = x * 2           # module-private helper
pub fn double(x) = scale(x)   # exported to importers
```

When a module marks any declaration with `pub` (or `export`), only `pub`/`export` items are visible to importers; accessing a private symbol from outside raises a compile-time import error. Legacy modules without any `pub` declarations keep all top-level items visible for backward compatibility.

## Packages, manifests (`lumen.toml`), and tests

The names of the parameters of a `pub fn`, and of the fields of a `pub struct`,
are part of what a package promises: callers can write `scale(x, factor=2)`.
Renaming one breaks such callers, so treat it like renaming the function.

Lumen supports both modern multi-file `lumen.toml` + `lumen.lock` packages and single-file `lumen.pkg` dependencies. Create a reusable library package with:

```powershell
lumen new --lib mypkg
cd mypkg
lumen test --all-backends
```

Manage dependencies and workspaces with:

```powershell
lumen add strutil              # adds from registry + updates lumen.toml & lumen.lock
lumen add mylib --path ..\mylib # local path dependency
lumen remove strutil           # removes from lumen.toml, lumen.lock & lumen_modules/
lumen install                  # restores all dependencies (--locked / --offline supported)
lumen search csv               # searches the registry index.json
lumen pkg check                # validates lumen.toml, package files & SHA-256 digests
lumen tree                     # prints the resolved dependency tree
lumen outdated                 # checks newer SemVer versions in the registry
lumen audit                    # verifies installed packages match lumen.lock tree_sha256
lumen publish                  # validates and builds a distributable package archive
```

`lumen.toml` supports `[workspace]` members, `[dev-dependencies]`, `[features]`, `build = "build.lm"` pre-build scripts, SemVer version constraints (`^`, `~`, `>=`, `<`, `*`, comma ranges), path dependencies, and Git dependencies (`git = "..."`, `tag`/`branch`/`rev`). `lumen.lock` records both download checksums and deterministic content `tree_sha256` hashes verified by `--locked` and `lumen audit`.

### Registry

By default, bare package names resolve against `https://raw.githubusercontent.com/JamesKnight0001/Lumen-packages/main`. You can override the registry per-project in `lumen.toml`:

```toml
[registry]
url = "https://raw.githubusercontent.com/your-org/lumen-packages/main"
```

Or globally via the `LUMEN_REGISTRY` environment variable (`LUMEN_REGISTRY` takes precedence over `[registry].url`).

### Search order

1. The importing file's directory (and relative `.mod` / `..mod` paths).
2. The entry file's directory (and `src/` inside a `lumen.toml` project).
3. Local `[dependencies]` `path` entries in `lumen.toml`.
4. `lumen_modules` inside the active `LUMEN_VENV`, project root, or working directory.

#### Integrity pins and legacy `lumen.pkg`

Dependencies in `lumen.toml` (`foo = { version = "^0.1.0", sha256 = "..." }`) or legacy `lumen.pkg` (`rng = https://example.com/rng.lm sha256=<64 hex>`) verify the exact SHA-256 digest before anything is cached or installed. Single-file `#!dep name source` directives also remain supported.

### Virtual environments

```powershell
lumen venv .\venv
$env:LUMEN_VENV = (Resolve-Path .\venv).Path
```

With the variable set, `lumen install` and `lumen add` write into that environment's `lumen_modules` directory, and the import resolver searches it first.
