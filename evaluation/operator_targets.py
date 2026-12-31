"""Keep paired browser evidence tied to one checkout and build variant."""

from contextlib import contextmanager, ExitStack
import hashlib
import os


@contextmanager
def claim(root, target, variant):
    import fcntl

    root, target = root.resolve(), target.resolve()
    if target.is_relative_to(root):
        raise ValueError("Use a dedicated build directory outside the checkout.")
    target.mkdir(mode=0o700, parents=True, exist_ok=True)
    # A different checkout can have older source timestamps than the last build.
    # Never adopt an existing target of unknown origin or erase its artifacts.
    marker = target / ".openemployee-operator-build"
    owner = root.stat()
    identity = f"{root}:{owner.st_dev}:{owner.st_ino}:{variant}"
    expected = hashlib.sha256(os.fsencode(identity)).hexdigest()
    if not marker.exists():
        if any(target.iterdir()):
            raise ValueError("Unclaimed nonempty Cargo target. Choose a fresh directory.")
        with marker.open("x", encoding="ascii") as stream:
            stream.write(expected)
    with marker.open(encoding="ascii") as stream:
        try:
            fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise RuntimeError("An operator comparison already uses this target.") from error
        if stream.read(65) != expected:
            raise ValueError("Cargo target belongs to another checkout or variant. Use a fresh directory.")
        yield


@contextmanager
def paired_targets(root, core, official, signed):
    core, official = core.resolve(), official.resolve()
    if core.is_relative_to(official) or official.is_relative_to(core):
        raise ValueError("Use non-overlapping targets for the two builds.")
    with ExitStack() as stack:
        stack.enter_context(claim(root, core, "core"))
        stack.enter_context(claim(root, official, "official-test-key" if signed else "official"))
        yield
