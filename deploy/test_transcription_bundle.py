"""Run the disconnected transcription handoff with inert bytes, not a model."""
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


class TranscriptionKit(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.release = self.root / "release"
        self.release.mkdir()
        self.kit = self.root / "transfer"
        self.active = self.root / "installed"
        self.tool = self.release / "transcription_bundle.py"
        shutil.copyfile(Path(__file__).with_name(self.tool.name), self.tool)
        self.pin = self.manifest("a")
        self.inputs = []
        for flag in ("cli", "model", "runtime-notice", "model-notice"):
            path = self.root / flag
            path.write_bytes(b"inert fixture " + flag.encode())
            self.inputs.extend(["--" + flag, path])
        self.pack = ["pack", self.kit, "--runtime-revision", "1.8.3", "--model-id",
                     "fixture/multilingual", "--model-revision", "r35", *self.inputs]

    def manifest(self, image):
        body = json.dumps({"images": {"runtime": "sha256:" + image * 64},
                           "files": {self.tool.name: sha256(self.tool.read_bytes()).hexdigest()}}).encode()
        (self.release / "manifest.json").write_bytes(body)
        return sha256(body).hexdigest()

    def run_kit(self, *args, expect=None):
        result = subprocess.run(
            [sys.executable, "-I", "-B", "-S", self.tool, "--release-digest", self.pin, *args],
            cwd=self.root, capture_output=True, text=True, timeout=10)
        if expect is not None:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(expect, result.stderr)
            self.assertNotIn("Traceback", result.stderr)
            self.assertEqual(result.stdout, "")
            return
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def transfer(self):
        return self.run_kit(*self.pack)["transcription_sha256"]

    def test_install_checks_exact_copied_bytes_and_reopens_without_the_transfer(self):
        unrelated = self.root / "unselected"
        unrelated.write_text("not for transfer")
        (self.root / "model").write_bytes(b"model" * 250_000)
        digest = self.transfer()
        self.assertEqual(sha256((self.kit / "transcription.json").read_bytes()).hexdigest(), digest)
        (self.kit / "tools/usr/bin/whisper-cli").chmod(0o600)
        record = self.run_kit("install", self.kit, self.active, "--digest", digest)
        self.assertEqual(record["runtime_revision"], "1.8.3")
        self.assertEqual(record["model_revision"], "r35")
        self.assertEqual(record["tokenizer"], "embedded-in-whisper.bin")
        self.assertEqual(record["runtime_image"], "sha256:" + "a" * 64)
        self.assertEqual(record["release_sha256"], self.pin)
        tools = Path(record["OPENEMPLOYEE_READER_TOOLS"])
        model = Path(record["OPENEMPLOYEE_WHISPER_MODEL"])
        self.assertEqual(tools, self.active / "tools")
        self.assertEqual(model, self.active / "whisper.bin")
        self.assertEqual(model.read_bytes(), (self.root / "model").read_bytes())
        self.assertEqual(record["files"]["whisper.bin"]["bytes"], 1_250_000)
        self.assertEqual(set(record["files"]), {"tools/usr/bin/whisper-cli", "whisper.bin",
                                                "notices/whisper.cpp.txt", "notices/model.txt"})
        self.assertTrue(os.access(tools / "usr/bin/whisper-cli", os.X_OK))
        self.run_kit("install", self.kit, self.active, "--digest", digest, expect="new transcription")
        shutil.rmtree(self.kit)
        self.assertEqual(self.run_kit("verify", self.active, "--digest", digest), record)
        model.chmod(0o644)
        self.run_kit("verify", self.active, "--digest", digest, expect="reader permissions")
        model.write_bytes(b"wrong model")
        model.chmod(0o444)
        self.run_kit("verify", self.active, "--digest", digest, expect="Changed transcription file")

    def test_rejects_wrong_release_or_kit_before_staging(self):
        digest = self.transfer()
        install = ["install", self.kit, self.active, "--digest"]
        self.run_kit(*install, "1" * 64, expect="trusted digest")
        self.manifest("b")
        self.run_kit(*install, digest, expect="trusted digest")
        self.pin = self.manifest("b")
        self.run_kit(*install, digest, expect="different application release")
        self.assertFalse(self.active.exists())

    def test_rejected_changes_never_replace_previous_install(self):
        digest = self.transfer()
        record = self.run_kit("install", self.kit, self.active, "--digest", digest)
        attempt = self.root / "next"
        for member in record["files"]:
            with self.subTest(member=member):
                path = self.kit / member
                original = path.read_bytes()
                path.chmod(0o600)
                path.write_bytes(original + b"-changed")
                self.run_kit("install", self.kit, attempt, "--digest", digest, expect="Copied files")
                self.assertFalse(attempt.exists())
                path.write_bytes(original)
        self.assertFalse(list(self.root.glob(".oe-speech-*")))
        self.assertEqual(self.run_kit("verify", self.active, "--digest", digest), record)

    def test_missing_notice_extra_tool_and_linked_directory_fail_closed(self):
        digest = self.transfer()
        install = ["install", self.kit, self.active, "--digest", digest]
        extra = self.kit / "tools/usr/bin/extra"
        extra.write_bytes(b"unapproved")
        self.run_kit(*install, expect="Unexpected or missing")
        extra.unlink()
        directory = self.kit / "tools/usr"
        directory.rename(self.root / "other")
        directory.symlink_to(self.root / "other", target_is_directory=True)
        self.run_kit(*install, expect="linked directory")
        directory.unlink()
        (self.root / "other").rename(directory)
        (self.kit / "notices/model.txt").unlink()
        self.run_kit(*install, expect="Unexpected or missing")
        self.assertFalse(self.active.exists())

    def test_missing_input_or_nested_kit_never_changes_product(self):
        self.run_kit("pack", self.release / "kit", *self.pack[2:], expect="outside")
        (self.root / "model-notice").write_bytes(b"")
        self.run_kit(*self.pack, expect="Empty file")
        self.assertFalse(self.kit.exists())
        self.assertEqual(sorted(p.name for p in self.release.iterdir()), ["manifest.json", self.tool.name])
