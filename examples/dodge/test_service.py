"""Exercise the score server and the game's wire client as separate processes."""
import argparse
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time


HERE = Path(__file__).resolve().parent
DEFAULT_COMPILER = HERE.parents[1] / "compiler/target/release/lumen.exe"


# Hosted modes name their engine and pin routing: plain `lumen run` is the VM,
# which may fall back or route to native code.
HOSTED_ENV = {
    "vm": {"LUMEN_VM_STRICT": "1", "LUMEN_RUN_NATIVE": "0"},
    "interp": {"LUMEN_RUN_NATIVE": "0"},
}


def command(compiler, source, mode, work):
    if mode in HOSTED_ENV:
        return [compiler, "run", "--" + mode, source]
    executable = work / f"{source.stem}-{mode}.exe"
    subprocess.run([compiler, "build", source, "--backend", mode, "-o", executable],
                   cwd=work, check=True)
    return [executable]


def request(port, payload, *, fragmented=False, terminate=True):
    data = payload if isinstance(payload, bytes) else json.dumps(payload).encode("ascii")
    if terminate:
        data += b"\n"
    with socket.create_connection(("127.0.0.1", port), timeout=5) as peer:
        if fragmented:
            peer.sendall(data[:3])
            time.sleep(0.02)
            peer.sendall(data[3:-1])
            time.sleep(0.02)
            peer.sendall(data[-1:])
        else:
            peer.sendall(data)
        peer.shutdown(socket.SHUT_WR)
        with peer.makefile("rb") as stream:
            line = stream.readline()
            assert line.endswith(b"\n"), line
            return json.loads(line)


def run_mode(compiler, mode, work):
    server = command(compiler, HERE / "server.lm", mode, work)
    probe = work / "client_probe.lm"
    shutil.copyfile(HERE / "wire.lm", work / "wire.lm")
    probe.write_text('import .wire\nfn main():\n'
                     '    print(wire.submit_score(wire.score_port(), 19, [0, -1, 1]))\n')
    client = command(compiler, probe, mode, work)
    with socket.socket() as reserve:
        reserve.bind(("127.0.0.1", 0))
        port = reserve.getsockname()[1]
    env = dict(os.environ, DODGE_PORT=str(port), **HOSTED_ENV.get(mode, {}))
    if mode == "interp":
        env.pop("LUMEN_VM_STRICT", None)
    with subprocess.Popen(server, env=env, cwd=work,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
        try:
            deadline = time.monotonic() + 12
            while True:
                if process.poll() is not None:
                    raise RuntimeError(f"{mode} server exited: {process.communicate()}")
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                        break
                except OSError:
                    if time.monotonic() >= deadline:
                        raise
                    time.sleep(0.04)

            board = {"op": "leaderboard"}
            assert request(port, board) == {"scores": []}
            submit = {"op": "submit_replay", "seed": 7, "inputs": [0, -1, 1]}
            assert request(port, {**submit, "score": 9999}, fragmented=True) == {"score": 3}
            assert subprocess.check_output(client, env=env, timeout=10).strip() == b"3"
            invalid = [
                b"broken JSON", b'{"op":"leaderboard"', b"null", [], {"op": "invalid"},
                {**submit, "seed": 65536}, {**submit, "seed": -1}, {**submit, "seed": True},
                {**submit, "seed": 2**48 + 19}, {**submit, "inputs": [1.0]},
                {**submit, "inputs": [2]}, {**submit, "inputs": [False]},
                {**submit, "inputs": {}}, {**submit, "inputs": [0] * 3601},
                b"[" * 4000 + b"]" * 4000, b'{"op":"leaderboard"}\0',
                b'{"op":"leaderboard","extra":"\xff"}', b" " * 32768, b" " * 98304,
            ]
            for bad in invalid:
                try:
                    reply = request(port, bad)
                except OSError as exc:
                    raise AssertionError(f"{mode} failed to answer {repr(bad)[:100]}") from exc
                assert "error" in reply, (repr(bad)[:100], reply)
            assert "error" in request(port, b'{"op":', terminate=False)
            assert request(port, board) == {"scores": [3, 3]}
            with socket.create_connection(("127.0.0.1", port), timeout=5) as idle:
                idle.sendall(b'{"op":')
                # A second client can leave the accept queue while this request is open.
                with socket.create_connection(("127.0.0.1", port), timeout=5):
                    pass
                with idle.makefile("rb") as stream:
                    assert "error" in json.loads(stream.readline())
            for length in range(1, 14):
                assert request(port, {**submit, "inputs": [0] * length}) == {"score": length}
            full = request(port, {**submit, "inputs": [0] * 3600})["score"]
            assert full == 143, full  # Collision on tick 144 in replay_fixture.lm.
            assert request(port, board) == {"scores": [full, 13, 12, 11, 10, 9, 8, 7, 6, 5]}
            assert request(port, {**submit, "seed": 31183, "inputs": [1] * 3600}) == {"score": 3600}
            # The terminating LF counts toward the 32 KiB limit.
            exact = json.dumps(board).encode().ljust(32767)
            assert "scores" in request(port, exact)
        except BaseException as error:
            process.terminate()
            out, err = process.communicate(timeout=10)
            error.add_note(f"server stdout={out!r}, stderr={err!r}")
            raise
        finally:
            process.terminate()
            process.wait(timeout=10)
    assert subprocess.check_output(client, env=env, timeout=10).strip() == b"nil"
    return full


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lumen", type=Path, default=DEFAULT_COMPILER)
    parser.add_argument("--modes", nargs="+", choices=["vm", "interp", "llvm", "asm"],
                        default=["vm", "interp", "llvm"] + (["asm"] if os.name == "nt" else []))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        scores = [run_mode(args.lumen.resolve(), mode, Path(tmp)) for mode in args.modes]
    assert len(set(scores)) == 1, scores
    print(f"Passed {', '.join(args.modes)} service and offline client checks. Replay score {scores[0]}.")


if __name__ == "__main__":
    main()
