"""Prepare, install and recheck a separate CPU whisper.cpp kit offline."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import stat
import sys
import tempfile


FORMAT = "openemployee.whisper-cpu.v1"
CLI = "tools/usr/bin/whisper-cli"
MODEL = "whisper.bin"
NOTICES = ("notices/whisper.cpp.txt", "notices/model.txt")
FILES = (CLI, MODEL, *NOTICES)
MANIFEST = "transcription.json"
DIRECTORIES = ("tools", "tools/usr", "tools/usr/bin", "notices")
LABELS = ("runtime_revision", "model_id", "model_revision")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def regular(path):
    require(path.resolve() == path.absolute() and path.is_file() and path.stat().st_nlink == 1,
            f"Missing, linked or irregular file: {path.name}")


def read_record(path, expected, limit):
    regular(path)
    with path.open("rb") as stream:
        body = stream.read(limit + 1)
    require(0 < len(body) <= limit and hashlib.sha256(body).hexdigest() == expected,
            f"Check the trusted digest and contents of {path.name}")
    return json.loads(body.decode("utf-8"))


def release(digest):
    tool = Path(__file__).resolve()
    data = read_record(tool.parent / "manifest.json", digest, 1_048_576)
    require(data["files"][tool.name] == hashlib.sha256(tool.read_bytes()).hexdigest(),
            "Use the transcription tool from the verified application bundle")
    image = data["images"]["runtime"]
    require(isinstance(image, str) and re.fullmatch(r"sha256:[0-9a-f]{64}", image),
            "Invalid application image ID")
    return {"release_sha256": digest, "runtime_image": image}


def inventory(application, labels, files):
    for key in LABELS:
        value = labels[key]
        require(isinstance(value, str) and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_./+-]{0,159}", value),
                f"Expected a specific {key}")
    return {"format": FORMAT, **application, **{key: labels[key] for key in LABELS},
            "tokenizer": "embedded-in-whisper.bin", "files": files}


def encoded(record):
    return (json.dumps(record, indent=2, sort_keys=True) + "\n").encode("utf-8")


def snapshot(path, destination=None):
    regular(path)
    sha = hashlib.sha256()
    count = 0
    with path.open("rb") as reader:
        for block in iter(lambda: reader.read(1024 * 1024), b""):
            count += len(block)
            sha.update(block)
            if destination is not None:
                destination.write(block)
    require(count, f"Empty file: {path.name}")
    return {"bytes": count, "sha256": sha.hexdigest()}


def check_tree(folder):
    require(folder.is_dir() and folder.resolve() == folder.absolute(),
            "Expected an unlinked transcription directory")
    expected = {*DIRECTORIES, *FILES, MANIFEST}
    for directory in ("", *DIRECTORIES):
        base = folder / directory
        require(base.is_dir() and not base.is_symlink(), f"Missing or linked directory: {directory}")
        names = {entry.relative_to(folder).as_posix() for entry in base.iterdir()}
        require(names == {p for p in expected if Path(p).parent == Path(directory)},
                f"Unexpected or missing transcription entry in {directory or 'bundle root'}")


def kit_record(folder, digest, application):
    check_tree(folder)
    record = read_record(folder / MANIFEST, digest, 16_384)
    for key, value in application.items():
        require(record[key] == value, "Transcription kit targets a different application release")
    return record


def verify(folder, digest, application):
    record = kit_record(folder, digest, application)
    for directory in DIRECTORIES:
        require(stat.S_IMODE((folder / directory).stat().st_mode) == 0o755,
                f"Reinstall to restore reader permissions: {directory}")
    files = {}
    for name in FILES:
        path = folder / name
        files[name] = snapshot(path)
        mode = 0o555 if name == CLI else 0o444
        require(stat.S_IMODE(path.stat().st_mode) == mode, f"Reinstall to restore reader permissions: {name}")
        require(files[name] == record["files"][name], f"Changed transcription file: {name}")
    actual = inventory(application, record, files)
    require(hashlib.sha256(encoded(actual)).hexdigest() == digest, "Invalid transcription inventory")
    return actual


def stage(folder, sources, application, labels, expected=None):
    require(not folder.exists() and not folder.is_symlink(), "Choose a new transcription directory")
    require(folder.parent.resolve() == folder.parent.absolute(), "Choose an unlinked destination")
    with tempfile.TemporaryDirectory(prefix=".oe-speech-", dir=folder.parent) as tmp:
        output = Path(tmp) / "kit"
        output.mkdir(mode=0o700)
        for directory in DIRECTORIES:
            (output / directory).mkdir()
            (output / directory).chmod(0o755)
        files = {}
        for name in FILES:
            path = output / name
            with path.open("xb") as target:
                files[name] = snapshot(sources[name], target)
            path.chmod(0o555 if name == CLI else 0o444)
        data = encoded(inventory(application, labels, files))
        digest = hashlib.sha256(data).hexdigest()
        require(expected is None or digest == expected, "Copied files do not match the trusted transcription kit")
        (output / MANIFEST).write_bytes(data)
        record = verify(output, digest, application)
        output.rename(folder)
    return digest, record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release-digest", required=True, help="Trusted application manifest SHA-256")
    actions = parser.add_subparsers(dest="command", required=True)
    pack = actions.add_parser("pack", help="Copy four approved local files into a new kit")
    pack.add_argument("destination", type=Path)
    for label in LABELS:
        pack.add_argument("--" + label.replace("_", "-"), required=True)
    for flag in ("cli", "model", "runtime-notice", "model-notice"):
        pack.add_argument("--" + flag, required=True, type=Path)
    for command in ("install", "verify"):
        action = actions.add_parser(command)
        action.add_argument("directory", type=Path)
        action.add_argument("--digest", required=True, help="Trusted transcription manifest SHA-256")
        if command == "install":
            action.add_argument("destination", type=Path)
    args = parser.parse_args()
    application = release(args.release_digest)
    release_root = Path(__file__).resolve().parent
    if args.command != "verify":
        require(not args.destination.resolve().is_relative_to(release_root),
                "Keep the transcription kit outside the application bundle")
    if args.command == "pack":
        sources = dict(zip(FILES, (args.cli, args.model, args.runtime_notice, args.model_notice)))
        digest, _ = stage(args.destination, sources, application, vars(args))
        print(json.dumps({"transcription_sha256": digest, **application}))
        return
    folder = args.directory
    if args.command == "install":
        require(not args.destination.resolve().is_relative_to(folder.resolve()),
                "Choose an installation directory outside the incoming kit")
        record = kit_record(folder, args.digest, application)
        # Check the bytes actually copied, not a second read from a removable drive.
        _, record = stage(args.destination, {name: folder / name for name in FILES}, application, record, args.digest)
        folder = args.destination
    else:
        record = verify(folder, args.digest, application)
    print(json.dumps({"transcription_sha256": args.digest, **record,
                      "OPENEMPLOYEE_READER_TOOLS": str(folder.resolve() / "tools"),
                      "OPENEMPLOYEE_WHISPER_MODEL": str(folder.resolve() / MODEL)}))


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, TypeError, ValueError, RecursionError) as error:
        sys.exit(f"Transcription kit: {error}")
