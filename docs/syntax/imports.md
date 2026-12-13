# Imports and multi-file programs

An `import` lets one Lumen file use declarations from another. To run this
example, save both files in the same directory.

## A module

**greet.lm**

```lumen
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

For built-in modules use the module's own name, such as `import math`
and `math.sqrt(9)`. An unqualified import of a built-in module name takes
precedence over a file of that name. See [the standard library](stdlib.md).

A leading dot makes the path relative to the importing file. One dot
starts in that file's directory, and each additional dot goes up one
level. For example, `import .util` loads a sibling and `import ..common`
loads `common.lm` in the parent directory. A relative path must stay
inside the permitted project or package root.

`from . import helper` loads `helper.lm` as a sibling module. With
`from pkg import sub`, Lumen first looks for `pkg.lm`. If it exists,
its declarations enter the shared namespace. Otherwise Lumen loads
`pkg/sub.lm`, accessible as `sub`.

## Imported declarations and startup

Imports contribute named functions, structs and their methods, top-level
constants, and `extern` declarations. Imported top-level statements,
including `let` bindings and calls, are skipped. Each imported file is
loaded once by resolved path, even when multiple modules import it.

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
[relative-import example](../../examples/relimports/main.lm).

## Shared function names

File imports share one global namespace. A qualified call such as
`greet.shout("hi")` resolves to the same function as `shout("hi")`.
Likewise, `from greet import shout` loads all the declarations in
`greet.lm`. Use distinct top-level names across files. If two free functions
share a name, Lumen warns and uses the last definition in the merged
program. The entry file's definitions follow imported definitions.

## Packages and environments

For a plain file import such as `import rng`, Lumen searches these
locations in order. For `import pkg.util` the same lookup uses
`pkg/util.lm` at each location.

1. The importing file's directory.
2. The entry file's directory.
3. `lumen_modules` inside the active `LUMEN_VENV`, if set.
4. `lumen_modules` in the process's current working directory.

`lumen install` downloads single-file packages over HTTPS on Windows.
Run it in the directory that contains the project's `lumen.pkg`.

```text
lumen install                    # install the dependencies listed in lumen.pkg
lumen install rng                # install a named registry package
```

### The manifest (`lumen.pkg`)

Installing by name or URL records the dependency under `[deps]`. For
example, a registry entry can be recorded as a bare name.

```ini
name = app
version = 0.1.0

[deps]
rng = rng
```

#### Integrity pins

A manifest dependency can include `sha256=` followed by the 64-digit
hexadecimal digest of the exact downloaded file. A mismatch rejects that
package before it is written. For example, the following digest is for the
UTF-8 text `fn roll() = 4` followed by one LF newline. Substitute the
package's actual URL and digest when using this syntax.

```ini
[deps]
rng = https://example.com/rng.lm sha256=8e9841354f47c3db7d11191807c78a45dd5728739126b16a67683f57652b40b5
```

A package can declare a transitive dependency in a source comment of the
form `#!dep name source`, with the same optional `sha256=` token. The
installer follows these dependencies and de-duplicates packages by name.

### Virtual environments

Create an environment and activate it for the current PowerShell session.

```powershell
lumen venv .\venv
$env:LUMEN_VENV = (Resolve-Path .\venv).Path
```

With the variable set, `lumen install` writes packages to the environment's
`lumen_modules` directory, and the import resolver searches that directory.

### Registry

A bare package name resolves to `<registry>/<name>/<name>.lm`. Set
`LUMEN_REGISTRY` to an HTTPS registry base URL to use another registry.
