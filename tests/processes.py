"""Run a program with a time limit that also ends what the program started.

subprocess.run's timeout ends only the direct child, then waits for the pipes
that its children (a compiler, a linker, the program under test) still hold,
so one hanging program blocks the whole run.
"""
import os
import subprocess


def kill_tree(proc):
    """End `proc` and everything it started."""
    if os.name == "nt":
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(proc.pid)], capture_output=True)
    else:
        try:
            os.killpg(proc.pid, 9)
        except OSError:
            proc.kill()


def run_limited(cmd, *, timeout, env=None, cwd=None, stdin=None, errors="replace"):
    """Run `cmd` with the text `stdin` as its input. Returns (exit code,
    stdout, stderr); the code is None when the time is over."""
    proc = subprocess.Popen(cmd, env=env, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            stdin=subprocess.DEVNULL if stdin is None else subprocess.PIPE,
                            encoding="utf-8", errors=errors, start_new_session=os.name != "nt")
    try:
        out, err = proc.communicate(stdin, timeout=timeout)
        return proc.returncode, out, err
    except subprocess.TimeoutExpired:
        kill_tree(proc)
        try:
            out, err = proc.communicate(timeout=10)
        except subprocess.TimeoutExpired:
            out, err = "", ""
        return None, out or "", err or ""
    except BaseException:   # Ctrl+C
        kill_tree(proc)
        raise
