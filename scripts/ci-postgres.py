"""Build the Core tests separately and run CI with a private PostgreSQL 16 socket."""

import hashlib
import os
from pathlib import Path
import pwd
import re
import resource
import shlex
import signal
import subprocess
import sys
import tarfile
import tempfile
from urllib.parse import urlencode
import urllib.request
import zipfile

# The self-hosted runner is itself a container. No Actions service container,
# privileged Docker socket, system-wide package install or published port.
ARCHIVE = "embedded-postgres-binaries-linux-amd64"
URL = f"https://repo.maven.apache.org/maven2/io/zonky/test/postgres/{ARCHIVE}/16.12.0/{ARCHIVE}-16.12.0.jar"
SHA256 = "74c257ff432e96f0b08015bb146fbeb9cc9a1a73b3538094d6dbc91e54c86b42"
APP_TEST_FEATURES = (
    "ci-test-jobs",
    "ci-test-rest-knowledge",
    "ci-test-rest-platform",
    "ci-test-rest-workflows",
)


def install(root):
    archive = root / "postgres.jar"
    urllib.request.urlretrieve(URL, archive)
    if hashlib.sha256(archive.read_bytes()).hexdigest() != SHA256:
        raise RuntimeError("PostgreSQL fixture archive did not match its pinned digest")
    with zipfile.ZipFile(archive) as package, package.open("postgres-linux-x86_64.txz") as raw:
        with tarfile.open(mode="r|xz", fileobj=raw) as files:
            files.extractall(root, filter="data")


def oom_kills():
    """Optional cgroup v2 evidence; never fail a job for a missing counter."""
    try:
        for line in Path("/sys/fs/cgroup/memory.events").read_text(encoding="ascii").splitlines():
            key, value = line.split()
            if key == "oom_kill":
                return int(value)
    except (OSError, ValueError):
        pass
    return None


def report_usage(before):
    after = oom_kills()
    peak = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    kills = after - before if before is not None and after is not None and after >= before else "unknown"
    # The group may include other processes. A kill is not proof of which
    # process ran out of memory, and a missing counter is not a zero.
    print(f"CI child peak RSS: {peak} KiB; cgroup OOM kills during command: {kills}", flush=True)


def _run_build(command):
    """Only a Cargo-confirmed rustc kill can repeat this compile-only step."""
    for attempt in range(2):
        before = oom_kills()
        killed = failed_build = other_error = False
        with subprocess.Popen(
            command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            env=dict(os.environ, CARGO_TERM_COLOR="never"),
        ) as child:
            for line in child.stdout:
                sys.stdout.buffer.write(line)
                sys.stdout.buffer.flush()
                if line.startswith(b"error: could not compile "):
                    failed_build = True
                elif line.startswith((b"error:", b"error[")):
                    other_error = True
                elif re.fullmatch(
                    rb"\s*process didn't exit successfully: `(?:\S+/)?rustc --crate-name \w+ .+`"
                    rb" \(signal: 9, SIGKILL: kill\)\s*", line,
                ):
                    killed = True
        report_usage(before)
        if attempt or child.returncode != 101 or not (killed and failed_build) or other_error:
            return child.returncode
        print("rustc was killed before tests ran; retrying compilation once.", flush=True)
    return child.returncode


def _workspace_test_commands(command):
    """Split Core app tests while leaving the default contributor harness intact."""
    boundary = command.index("--") if "--" in command else len(command)
    if "--workspace" not in command[:boundary]:
        return [command]
    # --exclude is legal only on the workspace invocation. The harness
    # arguments after -- must reach every test process unchanged.
    app = []
    args = iter(command[:boundary])
    for argument in args:
        if argument == "--workspace":
            continue
        if argument == "--exclude" or argument.startswith("--exclude="):
            name = next(args, None) if argument == "--exclude" else argument.split("=", 1)[1]
            if not name or name == "openemployee":
                return [command]
            continue
        app.append(argument)
    app.extend(command[boundary:])
    workspace = command.copy()
    pos = workspace.index("--workspace")
    workspace[pos + 1:pos + 1] = ["--exclude", "openemployee"]
    pos = app.index("test") + 1
    # Filtering the test harness with --lib otherwise drops binaries
    # and every integration target from both compilation and execution.
    integration = app[:pos] + ["-p", "openemployee", "--bins", "--test", "*"] + app[pos:]
    app[pos:pos] = ["-p", "openemployee", "--lib"]
    return [workspace] + [
        app[:pos + 3] + ["--features", feature] + app[pos + 3:]
        for feature in APP_TEST_FEATURES
    ] + [integration]


def build_workspace_tests():
    for command in _workspace_test_commands(
        ["cargo", "test", "--locked", "--workspace", "--jobs", "1", "--no-run"]
    ):
        result = _run_build(command)
        if result:
            return result
    return 0


def lint_app_tests():
    for feature in APP_TEST_FEATURES:
        before = oom_kills()
        result = subprocess.run([
            "cargo", "clippy", "--locked", "--package", "openemployee", "--all-targets",
            "--features", feature, "--jobs", "1", "--", "-D", "warnings",
        ])
        report_usage(before)
        if result.returncode:
            return result.returncode
    return 0


def execute(command, url):
    for sliced in _workspace_test_commands(command):
        before = oom_kills()
        # Cargo can be killed independently of the test process. Its inherited
        # output pipe stays open until the last writer exits. Drain it before
        # tearing down the private PostgreSQL socket, even on a launcher failure.
        with subprocess.Popen(
            sliced, env=dict(os.environ, DATABASE_URL=url),
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        ) as result:
            while chunk := result.stdout.read1(65536):
                sys.stdout.buffer.write(chunk)
                sys.stdout.buffer.flush()
        report_usage(before)
        if result.returncode < 0:
            signum = -result.returncode
            print(f"CI launcher terminated by {signal.strsignal(signum)} (signal {signum})", flush=True)
            return 128 + signum
        if result.returncode:
            return result.returncode
    return 0


def run(command):
    if not command:
        raise SystemExit("Expected a test command")
    if command == ["--build-workspace-tests"]:
        return build_workspace_tests()
    if command == ["--lint-app-tests"]:
        return lint_app_tests()
    # RUNNER_TEMP can be a Windows bind mount longer than a Unix socket
    # path and cannot reliably enforce PostgreSQL's directory permissions.
    with tempfile.TemporaryDirectory(prefix="oe-pg-") as scratch:
        root = Path(scratch).resolve()
        install(root)
        service = root / "server"
        service.mkdir(mode=0o700)
        identity = {}
        if os.geteuid() == 0:
            # The container runs the job as root. Only the database process
            # and its private data directory belong to the unprivileged user.
            account = pwd.getpwnam("nobody")
            os.chown(service, account.pw_uid, account.pw_gid)
            root.chmod(0o711)
            identity = dict(user=account.pw_uid, group=account.pw_gid, extra_groups=[])
        server = dict(cwd=service, check=True, env={"PATH":os.defpath, "LC_ALL":"C"}, **identity)
        data = service / "cluster"
        log = service / "postgres.log"
        subprocess.run([
            root / "bin/initdb", "-D", data, "--username=openemployee", "--locale=C",
            "--encoding=UTF8", "--auth-local=trust", "--auth-host=reject",
        ], stdout=subprocess.DEVNULL, **server)
        ctl = [root / "bin/pg_ctl", "-D", data, "-w"]
        # Serial, short-lived fixtures share the runner with the Rust toolchain.
        options = shlex.join(["-c", "listen_addresses=", "-k", str(service),
                             "-c", "shared_buffers=32MB", "-c", "wal_buffers=1MB"])
        try:
            subprocess.run([*ctl, "start", "-l", log, "-o", options], **server)
        except subprocess.CalledProcessError:
            if log.exists():
                print(log.read_text()[-2048:], file=sys.stderr)
            raise
        try:
            url = "postgresql://openemployee@localhost/postgres?" + urlencode({"host": str(service)})
            return execute(command, url)
        finally:
            subprocess.run([*ctl, "stop", "-m", "fast"], **server)


if __name__ == "__main__":
    raise SystemExit(run(sys.argv[1:]))
