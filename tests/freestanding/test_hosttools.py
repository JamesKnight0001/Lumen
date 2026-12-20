"""Tool discovery for the freestanding harnesses, including missing tools.

Run: python tests/freestanding/test_hosttools.py
"""
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import hosttools  # noqa: E402


class QemuDiscovery(unittest.TestCase):
    def test_none_means_missing(self):
        with mock.patch.dict(os.environ, {"LUMEN_QEMU": "none"}):
            self.assertIsNone(hosttools.qemu())

    def test_configured_path_that_does_not_exist_is_missing(self):
        with mock.patch.dict(os.environ, {"LUMEN_QEMU": str(HERE / "no-such-qemu")}):
            self.assertIsNone(hosttools.qemu())

    def test_found_on_path(self):
        with tempfile.TemporaryDirectory() as td:
            name = "qemu-system-x86_64" + (".exe" if os.name == "nt" else "")
            fake = Path(td) / name
            fake.write_bytes(b"")
            fake.chmod(0o755)
            env = {"PATH": td}
            env.pop("LUMEN_QEMU", None)
            with mock.patch.dict(os.environ, env, clear=False):
                os.environ.pop("LUMEN_QEMU", None)
                found = hosttools.qemu()
            self.assertEqual(found and found.resolve(), fake.resolve())

    def test_compiler_comes_from_lumen_bin(self):
        with mock.patch.dict(os.environ, {"LUMEN_BIN": "/opt/lumen/bin/lumen"}):
            self.assertEqual(hosttools.lumen_bin(), Path("/opt/lumen/bin/lumen"))


class MissingQemuIsReportedAsSkip(unittest.TestCase):
    """With QEMU missing, a harness still checks its images and ends in SKIP."""

    def test_os64_harness_skips_boots_but_builds_images(self):
        if not hosttools.lumen_bin().exists():
            self.skipTest(f"compiler not built at {hosttools.lumen_bin()}")
        env = dict(os.environ, LUMEN_QEMU="none")
        r = subprocess.run([sys.executable, str(HERE / "run_os64_test.py")],
                           capture_output=True, text=True, env=env, timeout=600)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("[PASS] built x86_64-unknown-uefi .efi image", r.stdout)
        self.assertRegex(r.stdout, r"(?m)^SKIP: qemu-system-x86_64 not found")
        self.assertNotIn("QEMU booted", r.stdout)


if __name__ == "__main__":
    unittest.main()
