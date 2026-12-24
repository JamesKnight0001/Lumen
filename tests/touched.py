"""The suites that a change needs, for `gate.py --changed`.

A file selects the suites of every rule that names it, and the fast level
always runs. A file that no rule names selects everything, so a new part of
the compiler is tested in full until it has a rule.
"""
import re
import subprocess

EVERYTHING = "everything"

RUNTIME = ("c-warnings c-ordered-map c-alloc-accounting c-scratch-unwind c-literal-race c-runtime-safety threads "
           "dll dll-gc ffi-windows ffi-linux abi stacktrace split-units stress-sweep memory-limits tensor-memory "
           "wrong-arguments encrypted-websockets encrypted-connections library-examples examples packages")
RUST = "clippy stress-sweep docs examples lumenlance packages"
NATIVE = ("threads dll dll-gc ffi-windows ffi-linux abi stacktrace split-units debug-builds debugger check-targets "
          "interop-layout interop-struct-regs interop-call-abi interop-bindgen")
BARE = ("freestanding freestanding-tools freestanding-core os64 kernel-example baremetal-driver check-targets")
LIBRARY = ("wrong-arguments format-specs parsers memory-limits tensor-memory encrypted-websockets "
           "encrypted-connections library-examples library-journey database-journey todo-cli-journey python-ports "
           "notes-journey notes-web-journey notes-load-journey")
SYNTAX = f"fuzz parsers {BARE} {NATIVE} python-ports lumen-lang"

# (what a path starts with, as a regular expression; the names of the suites)
RULES = [
    (r"compiler/runtime/", RUNTIME),
    (r"compiler/src/(codegen|llvm|mir|opt|escape|exports|ffi|cabi|c_text|struct_abi|debug_info|hosted_target"
     r"|toolchain|byte_pointers|runtime_source|small_alloc|win_icon|bindgen|embed)\b", f"{RUST} {NATIVE} {BARE}"),
    (r"compiler/src/llvm(gen|_units|_nogc)", f"{RUST} {NATIVE} {BARE}"),
    (r"compiler/src/(ffi|codegen|llvm|struct)_\w+", f"{RUST} {NATIVE} {BARE}"),
    (r"compiler/src/(freestanding|nogc|gpugen)\b", f"{RUST} {NATIVE} {BARE}"),
    (r"compiler/src/(lexer|parser|parse|desugar|defaults|imports|lines|wrong_text|other_languages)\b",
     f"{RUST} {SYNTAX}"),
    (r"compiler/src/(interp|vm|builtins|builtin_names|stdlib_\w+|net|http|chunked|regex_engine|sha256|tensor_\w+"
     r"|task_errors|raw_bytes|lstr|int_ops|cycles|refs|raised|private_dir)\b", f"{RUST} {LIBRARY}"),
    (r"compiler/stdlib/", f"{LIBRARY} docs examples threads"),
    (r"compiler/tests/ordered_map_runtime\.c", "c-ordered-map"),
    (r"compiler/tests/", "clippy"),
    (r"docs/", "docs library-examples"),
    (r"examples/dodge/", "dodge-replay dodge-service examples"),
    (r"examples/ports/", "python-ports examples"),
    (r"examples/(kernel|os\w*)/", f"{BARE} examples"),
    (r"examples/ffi/", "ffi-windows ffi-linux examples"),
    (r"examples/(todo|notes|library|database)\w*/",
     "todo-cli-journey library-journey database-journey notes-journey notes-web-journey notes-load-journey examples"),
    (r"examples/", "examples"),
    (r"tests/(run_tests\.py|regressions/|expected/|golden_|g_|mir_corpus/)", "stress-sweep"),
    (r"tests/(gate|test_gate|touched|check_versions|check_format|test_run_tests)\.py", ""),
    (r"(bench|assets)/|[^/]+\.md$|LICENSE$|(\w+/)*\.git(ignore|attributes)$", ""),
]


def files_since(base, root):
    """The files that differ from where the branch left `base`, with those that
    are not committed."""
    def git(*args):
        done = subprocess.run(["git", "-C", root, *args], capture_output=True, text=True, encoding="utf-8")
        if done.returncode:
            raise ValueError(done.stderr.strip() or f"git {args[0]} failed")
        return done.stdout.split("\n")

    start = git("merge-base", base, "HEAD")[0]
    return sorted({f for f in git("diff", "--name-only", "--no-renames", start)
                   + git("ls-files", "--others", "--exclude-standard") if f})


def suites_for(files, suites):
    """The names among `suites` that the files select, and for each file what
    selected them."""
    chosen, reasons = set(), {}
    for file in files:
        names, known = set(), False
        for pattern, wanted in RULES:
            if re.match(pattern, file):
                known = True
                names.update(wanted.split())
        folder = re.match(r"tests/(\w+)/|tests/(\w+\.\w+)$", file)
        if folder:
            # A file of a suite selects each suite that its folder or it runs.
            part = folder.group(1) or folder.group(2)
            own = {s.name for s in suites if any(part in re.split(r"[\\/]", c) for c in s.cmd)}
            known = known or bool(own)
            names.update(own)
        if not known:
            names = {s.name for s in suites}
        reasons[file] = sorted(names) if known else [EVERYTHING]
        chosen |= names
    if files:
        chosen |= {s.name for s in suites if s.level == "fast"}
    return chosen, reasons
