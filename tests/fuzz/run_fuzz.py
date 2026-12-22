"""Differential fuzzing across Lumen's engines (TEST-05).

Each generator writes deterministic, terminating programs from a seed. Every
program runs on the interpreter (the reference) and the strict VM, and every
`--native-every`-th program also runs as an LLVM and an ASM build. A program
is flagged when an engine's output differs from the reference, the reference
stops on an error (the generator wrote an invalid program), an engine times
out, a build fails, or an engine exits 0 without printing anything.

Each flagged program is saved under --out as gen<g>-<seed>/ with the source,
every engine's raw stdout and stderr, and meta.json, which holds the commands,
environment overrides, exit codes, the reason and a replay command line.

    python Lumen/tests/fuzz/run_fuzz.py                  # 200 seeds per generator
    python Lumen/tests/fuzz/run_fuzz.py --seeds 1000     # the nightly size
    python Lumen/tests/fuzz/run_fuzz.py --generators 2 --first-seed 1234 --seeds 1

The last line prints `RESULT: <passed> passed, <flagged> failed`; the exit
status is 1 when anything is flagged.
"""
import argparse
import concurrent.futures
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from gen import Gen  # noqa: E402
from gen2 import Gen2  # noqa: E402
from gen3 import Gen3  # noqa: E402
from gen4 import Gen4  # noqa: E402
from gen5 import Gen5  # noqa: E402

GENERATORS = {"1": Gen, "2": Gen2, "3": Gen3, "4": Gen4, "5": Gen5}
EXE = ".exe" if os.name == "nt" else ""
ROOT = os.path.dirname(os.path.dirname(HERE))
DEFAULT_LUMEN = os.environ.get("LUMEN_BIN") or os.path.join(ROOT, "compiler", "target", "debug", "lumen" + EXE)

# Environment each engine runs with. Clearing LUMEN_NO_OPT keeps the
# optimizer on unless --no-opt asks for the other configuration.
HOSTED = {
    "interp": (["run", "--interp"], {"LUMEN_RUN_NATIVE": "0"}),
    "vm": (["run", "--vm"], {"LUMEN_VM_STRICT": "1", "LUMEN_RUN_NATIVE": "0"}),
}
NATIVE = ("llvm", "asm")
CLEARED = ("LUMEN_VM", "LUMEN_VM_STRICT", "LUMEN_RUN_NATIVE", "LUMEN_NO_OPT", "LUMEN_GC_STRESS", "LUMEN_CYCLE_STRESS")


def norm(stdout, stderr, code):
    """What engines must agree on: stdout and, on failure, stderr up to the
    stack trace (optimized LLVM may drop inlined frames). The source and caret
    lines do not count: native programs do not print them (decision 0015)."""
    out = stdout.replace("\r\n", "\n").rstrip()
    if code:
        report = stderr.replace("\r\n", "\n").partition("stack trace:\n")[0]
        msg = re.sub(r"(?m)^ +\d* \| .*\n", "", report).strip() or f"exit {code}"
        out = (out + "\n" if out else "") + "[error] " + msg
    return out


def kill_tree(proc):
    """Kill proc and everything it started. subprocess.run's timeout kills only
    the direct child, then waits for pipes that grandchildren (gcc, ld,
    lto-wrapper) still hold, so a hung linker blocked a whole run."""
    if os.name == "nt":
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(proc.pid)], capture_output=True)
    else:
        try:
            os.killpg(proc.pid, 9)
        except OSError:
            proc.kill()


def run_cmd(cmd, env, cwd, timeout):
    """Run one command; returns (code, stdout, stderr), code None on timeout."""
    extra = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if os.name == "nt" else {"start_new_session": True}
    proc = subprocess.Popen(cmd, env=env, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            stdin=subprocess.DEVNULL, encoding="utf-8", errors="replace", **extra)
    try:
        out, err = proc.communicate(timeout=timeout)
        return proc.returncode, out, err
    except subprocess.TimeoutExpired:
        kill_tree(proc)
        try:
            out, err = proc.communicate(timeout=10)
        except subprocess.TimeoutExpired:
            out, err = "", ""
        return None, out or "", err or ""


def engine_env(overrides, no_opt):
    env = {k: v for k, v in os.environ.items() if k not in CLEARED}
    env.update(overrides)
    if no_opt:
        env["LUMEN_NO_OPT"] = "1"
    return env


def check(job, opts, runner):
    """Generate and run one program. Returns None when it passes, else a
    failure record."""
    g, seed = job
    src = GENERATORS[g](seed).program()
    work = tempfile.mkdtemp(prefix=f"lumen-fuzz-g{g}-{seed}-")
    try:
        path = os.path.join(work, "p.lm")
        with open(path, "w", encoding="utf-8", newline="\n") as fh:
            fh.write(src)
        native = opts.native_every > 0 and seed % opts.native_every == 0
        engines = [e for e in opts.engines if e in HOSTED or (native and e in NATIVE)]
        runs = {}
        for e in engines:
            if e in HOSTED:
                args, over = HOSTED[e]
                cmd = [opts.lumen, *args, "p.lm"]
                code, out, err = runner(cmd, engine_env(over, opts.no_opt), work, opts.timeout)
                runs[e] = {"cmd": cmd, "env": over, "code": code, "stdout": out, "stderr": err}
            else:
                exe = f"p_{e}{EXE}"
                bcmd = [opts.lumen, "build", "--backend", e, "p.lm", "-o", exe]
                bcode, bout, berr = runner(bcmd, engine_env({}, opts.no_opt), work, opts.timeout)
                rec = {"build_cmd": bcmd, "build_code": bcode, "build_output": bout + berr, "env": {}}
                if bcode == 0 and os.path.exists(os.path.join(work, exe)):
                    cmd = [os.path.join(work, exe)]
                    code, out, err = runner(cmd, engine_env({}, False), work, opts.timeout)
                    rec.update(cmd=cmd, code=code, stdout=out, stderr=err)
                else:
                    rec.update(cmd=None, code="build failed", stdout="", stderr="")
                runs[e] = rec
        if opts.plant and opts.plant in runs and runs[opts.plant].get("code") == 0:
            runs[opts.plant]["stdout"] += "planted divergence\n"   # self-test hook

        reasons = []
        for e, r in runs.items():
            if r["code"] is None:
                reasons.append(f"{e}: timeout after {opts.timeout}s")
            elif r["code"] == "build failed":
                reasons.append(f"{e}: build failed")
            elif r["code"] == 0 and not r["stdout"].strip():
                reasons.append(f"{e}: no output")
        ref = runs.get("interp")
        if ref and isinstance(ref["code"], int):
            if ref["code"] != 0:
                reasons.append("interp: the reference stopped on an error (invalid generated program?)")
            want = norm(ref["stdout"], ref["stderr"], ref["code"])
            for e, r in runs.items():
                if e != "interp" and isinstance(r["code"], int) and norm(r["stdout"], r["stderr"], r["code"]) != want:
                    reasons.append(f"{e}: output differs from interp")
        if not reasons:
            return None
        return {"generator": g, "seed": seed, "source": src, "runs": runs, "reasons": reasons,
                "engines": engines, "native": native}
    finally:
        shutil.rmtree(work, ignore_errors=True)


def replay_line(fail, opts):
    parts = ["python", "Lumen/tests/fuzz/run_fuzz.py", "--generators", fail["generator"],
             "--first-seed", str(fail["seed"]), "--seeds", "1", "--engines", ",".join(fail["engines"]),
             "--native-every", "1" if fail["native"] else "0"]
    if opts.no_opt:
        parts.append("--no-opt")
    if opts.plant:
        parts += ["--plant", opts.plant]
    return " ".join(parts)


def save(fail, opts):
    d = os.path.join(opts.out, f"gen{fail['generator']}-{fail['seed']}")
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, "source.lm"), "w", encoding="utf-8", newline="\n") as fh:
        fh.write(fail["source"])
    meta = {"generator": f"gen{'' if fail['generator'] == '1' else fail['generator']}.py",
            "seed": fail["seed"], "reasons": fail["reasons"], "no_opt": opts.no_opt,
            "replay": replay_line(fail, opts), "engines": {}}
    for e, r in fail["runs"].items():
        with open(os.path.join(d, f"{e}.stdout"), "w", encoding="utf-8", newline="\n") as fh:
            fh.write(r.get("stdout") or "")
        with open(os.path.join(d, f"{e}.stderr"), "w", encoding="utf-8", newline="\n") as fh:
            fh.write((r.get("build_output") or "") + (r.get("stderr") or ""))
        meta["engines"][e] = {k: r.get(k) for k in ("cmd", "build_cmd", "env", "code", "build_code") if k in r}
    with open(os.path.join(d, "meta.json"), "w", encoding="utf-8") as fh:
        json.dump(meta, fh, indent=2)
    return d


def main(argv=None, runner=run_cmd):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--lumen", default=DEFAULT_LUMEN)
    ap.add_argument("--generators", default="1,2,3,4,5")
    ap.add_argument("--seeds", type=int, default=200, help="programs per generator")
    ap.add_argument("--first-seed", type=int, default=1)
    ap.add_argument("--native-every", type=int, default=5, help="0 runs no native builds")
    ap.add_argument("--engines", default="interp,vm,llvm,asm")
    ap.add_argument("--timeout", type=float, default=60)
    ap.add_argument("--jobs", type=int, default=max(1, (os.cpu_count() or 2) // 2))
    ap.add_argument("--out", default=os.path.join(HERE, "failures"))
    ap.add_argument("--no-opt", action="store_true", help="run with LUMEN_NO_OPT=1")
    ap.add_argument("--plant", help=argparse.SUPPRESS)
    opts = ap.parse_args(argv)
    # Engines run inside per-program temporary directories.
    opts.lumen, opts.out = os.path.abspath(opts.lumen), os.path.abspath(opts.out)
    opts.engines = [e for e in opts.engines.split(",") if e]
    unknown = [e for e in opts.engines if e not in HOSTED and e not in NATIVE]
    gens = [g for g in opts.generators.split(",") if g]
    bad_gens = [g for g in gens if g not in GENERATORS]
    if unknown or bad_gens or "interp" not in opts.engines:
        print(f"run_fuzz: unknown engines {unknown} or generators {bad_gens}; interp is required as the reference")
        return 2
    if not os.path.exists(opts.lumen):
        print(f"run_fuzz: compiler not found: {opts.lumen} (build it, or pass --lumen / set LUMEN_BIN)")
        return 2

    jobs = [(g, s) for g in gens for s in range(opts.first_seed, opts.first_seed + opts.seeds)]
    fails = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, opts.jobs)) as pool:
        for fail in pool.map(lambda j: check(j, opts, runner), jobs):
            if fail:
                d = save(fail, opts)
                fails.append(fail)
                print(f"FLAG gen{fail['generator']} seed {fail['seed']}: {'; '.join(fail['reasons'])}  -> {d}", flush=True)
    native = sum(1 for _, s in jobs if opts.native_every > 0 and s % opts.native_every == 0)
    per = ", ".join(f"gen{g} {opts.seeds}" for g in gens)
    print(f"fuzz: {len(jobs)} programs ({per}), native builds on {native}, engines {','.join(opts.engines)}"
          f"{', optimizer off' if opts.no_opt else ''}; {len(fails)} flagged")
    print(f"RESULT: {len(jobs) - len(fails)} passed, {len(fails)} failed")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
