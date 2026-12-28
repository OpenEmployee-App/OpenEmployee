"""Only a known demo failure category may cross the private command boundary."""
import subprocess
import unittest
from unittest.mock import patch

from helm import qualify


class PrivateFixtureDiagnostics(unittest.TestCase):
    def test_demo_guidance_never_echoes_private_output(self):
        for args, message, hint in (
            (["openemployee", "demo", "--cycle"],
             "Error: the reference task did not retain its scheduled wait", "scheduled wait"),
            (["openemployee", "demo"], "Error: Demo stopped: unfinished work.", "unfinished work"),
            (["openemployee", "demo"], "Error: Demo stopped: reference seats unavailable.", "pause"),
            (["openemployee", "demo"], "Error: Demo stopped: fixture queue busy.", "wait for the other demo"),
            (["openemployee", "demo", "--cycle"],
             "Error: the reference task's checkpoint changed", "scheduled wait"),
            (["openemployee", "demo", "--cycle"], "Error: PRIVATE", "inspect tasks and receipts"),
            (["openemployee", "fixture-session"], "Error: Demo stopped: unfinished work.",
             "private fixture command failed"),
        ):
            with self.subTest(args=args, message=message):
                result = subprocess.CompletedProcess(args, 1, "PRIVATE stdout", message + "\nPRIVATE stderr")
                with patch.object(qualify.subprocess, "run", return_value=result):
                    with self.assertRaisesRegex(RuntimeError, hint) as raised:
                        qualify.command(["docker", "exec", "-i", "PRIVATE", *args], sensitive=True)
                self.assertNotIn("PRIVATE", str(raised.exception))

    def test_private_timeout_does_not_print_command_arguments(self):
        args = ["docker", "exec", "PRIVATE", "openemployee", "demo", "--cycle"]
        error = subprocess.TimeoutExpired(args, 1, stderr=b"PRIVATE")
        with patch.object(qualify.subprocess, "run", side_effect=error):
            with self.assertRaisesRegex(RuntimeError, "timed out") as raised:
                qualify.command(args, sensitive=True)
        self.assertNotIn("PRIVATE", str(raised.exception))
        self.assertIn("inspect tasks and receipts", str(raised.exception))
        self.assertTrue(raised.exception.__suppress_context__)
