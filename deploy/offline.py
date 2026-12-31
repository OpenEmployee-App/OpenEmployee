"""Prepare and validate a self-contained Linux/amd64 Compose installation."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parent
LEGACY_FILES = (
    "README.md", "connectors.md", "windows.md", "browser.md", "skills.md",
    "offline.py", "offline.md", "helm/openemployee/Chart.yaml",
    "helm/openemployee/values.yaml", "helm/openemployee/templates/_helpers.tpl",
    "helm/openemployee/templates/api.yaml", "helm/openemployee/templates/executor.yaml",
)
V3_FILES = LEGACY_FILES + (
    "assistant.md", "calculations.md", "file-import.md", "gateway.md",
    "governing-passages.md", "hooks.md", "hybrid.md", "job-actions.md",
    "knowledge-corrections.md", "knowledge-notifications.md", "local-admin.md",
    "media.md", "onboarding.md", "organization.md", "research-briefs.md",
    "worker-research.md", "postgres-vector.sql", "compose.transcription.yaml", "compose.recovered.yaml",
    "helm/openemployee/templates/workers.yaml", "helm/openemployee/values.schema.json",
)
V4_FILES = V3_FILES + ("github-delivery.md",)
V5_FILES = V4_FILES + ("team-rounds.md",)
V6_FILES = V5_FILES + ("activity.md", "notion.md")
V7_FILES = V6_FILES + ("chat-apps.md", "slack-app-setup.md", "teams-app-setup.md", "google-chat-setup.md")
V8_FILES = V7_FILES + ("webex-setup.md",)
V9_FILES = V8_FILES + ("zoom-chat-setup.md", "mattermost-intake.md")
V10_FILES = V9_FILES + ("line-works-setup.md",)
V11_FILES = V10_FILES + ("zoho-cliq-setup.md", "rocket-chat-setup.md")
V12_FILES = V11_FILES + ("matrix-setup.md", "discord-setup.md")
V15_FILES = V12_FILES + ("delegation.md",)
V17_FILES = V15_FILES + ("tool-modules.md",)
V18_FILES = V17_FILES + ("model-recovery.md",)
V19_FILES = V18_FILES + ("usage-failures.md",)
V20_FILES = V19_FILES + ("meetings.md",)
V21_FILES = V20_FILES + ("tracker-identity.md",)
V22_FILES = V21_FILES + ("issue-creation.md",)
V24_FILES = V22_FILES + ("issue-import.md", "team-routing.md", "procedure-discovery.md")
V26_FILES = V24_FILES + ("preview-gateway.md", "workspace-controller.md")
V28_FILES = V26_FILES + ("usage_statements.py",)
V29_FILES = V28_FILES + ("transcription_bundle.py",)
# The tracker branch also numbered its first guide v30. The main-line
# v30 inventory retained the v29 guides and added the gate schema instead.
TRACKER_V30_FILES = V29_FILES + ("linear-issue-creation.md",)
V31_FILES = TRACKER_V30_FILES + ("jira-cloud-issue-creation.md",)
V32_FILES = V31_FILES + ("jira-dc-issue-creation.md",)
V33_FILES = V32_FILES + ("linear-issue-comment.md",)
V34_FILES = V33_FILES + ("jira-cloud-issue-comment.md",)
V35_FILES = V34_FILES + ("jira-dc-issue-comment.md",)
V36_FILES = V35_FILES + ("search/README.md", "search/compose.yaml", "search/settings.yml")
V37_FILES = V36_FILES + ("private_browser.py",)
GUIDES_SINCE_V15 = {
    15: V15_FILES, 16: V15_FILES, 17: V17_FILES, 18: V18_FILES, 19: V19_FILES, 20: V20_FILES,
    21: V21_FILES, 22: V22_FILES, 23: V22_FILES, 24: V24_FILES, 25: V24_FILES,
    26: V26_FILES, 27: V26_FILES, 28: V28_FILES, 29: V29_FILES,
    30: V29_FILES, 31: V31_FILES, 32: V32_FILES, 33: V33_FILES, 34: V34_FILES, 35: V35_FILES, 36: V36_FILES,
    37: V37_FILES,
}
V3_ROOT_FILES = (
    "schemas/README.md", "schemas/event-hook-v1.json", "schemas/knowledge-v1.json",
    "schemas/role-pack-v1.json", "schemas/organization-v1.json", "schemas/runtime-v1.json",
    "schemas/skills-v1.json", "fixtures/hooks/receiver.py", "fixtures/openapi/invoice.json",
    "fixtures/mcp/invoice-connection.json", "fixtures/portal/role.json",
    "fixtures/portal/operation.json", "fixtures/portal/original.html",
    "fixtures/portal/changed.html", "fixtures/portal/ambiguous.html",
)
V4_ROOT_FILES = V3_ROOT_FILES + ("crates/app/src/execute/github.graphql",)
V5_ROOT_FILES = V4_ROOT_FILES + ("schemas/team-rounds-v1.json",)
V15_ROOT_FILES = V5_ROOT_FILES + ("schemas/peer-delegation-v1.json",)
V23_ROOT_FILES = V15_ROOT_FILES + ("fixtures/portal/choice.html", "fixtures/portal/choice-changed.html")
V25_ROOT_FILES = V23_ROOT_FILES + ("fixtures/mcp/order-lookup.json",)
V27_ROOT_FILES = V25_ROOT_FILES + (
    "fixtures/portal/delivery.html", "fixtures/portal/delivery-changed.html",
    "fixtures/portal/delivery-role.json", "fixtures/portal/delivery-operation.json",
)
ROOT_FILES = V27_ROOT_FILES + (
    "schemas/release-gate-v1.json",
)
CURRENT_ROOT_FILES = ROOT_FILES + ("schemas/swarm-v1.json",)
VERSION = 37
FILES = GUIDES_SINCE_V15[VERSION]
ASSET_NOTICES = {
    "passkey-notices.txt": "passkey-notices.txt",
    "dm-sans-license.txt": "fonts/OFL.txt",
}
V3_WORKERS = {
    "knowledge-poller": "knowledge", "mail-poller": "mail", "tracker-poller": "tracker",
    "hook-delivery": "hooks", "slack-delivery": "slack", "teams-delivery": "teams",
}
WORKERS = {**V3_WORKERS, "mattermost-poller": "mattermost"}
DATABASES = {"pgvector": "pgvector/pgvector:0.8.1-pg16-bookworm", "lexical": "postgres:16-alpine"}
LEGACY_ROLES = ("billing", "customer-success", "operations")
ROLES = LEGACY_ROLES + (
    "customer-support", "sales-operations", "recruiting", "procurement", "it-service-desk",
    "project-coordination", "marketing-operations", "data-analyst", "quality-assurance",
    "software-developer", "security-engineer", "product-owner", "it-architect",
    "site-reliability", "data-engineer",
)
BRIEFS = ("museum-loans", "freight-laytime", "broadcast-rights",
          "interpreting", "utility-settlement", "localization")
IMAGES = ("runtime", "database")
LEGACY_CORE = "MIT"
LEGACY_OFFICIAL = "MIT AND LicenseRef-OpenEmployee-Enterprise"
CORE_TERMS = "FSL-1.1-MIT AND MIT"
OFFICIAL_TERMS = CORE_TERMS + " AND LicenseRef-OpenEmployee-Enterprise"
# One withdrawn v15 candidate could revive unfinished delegation on restore.
# Docker reports either the OCI manifest or its image configuration digest.
WITHDRAWN_IMAGES = {
    "sha256:028f4e87b1f584969e5096f5bc5b8c2aafc12f745d800bcbb76ab119646e89f9",
    "sha256:bcfdd3907cd93f26667399efde3af7b40b8a6756bd7066c2b435673faac39047",
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check_image(identity):
    require(isinstance(identity, str) and re.fullmatch(r"sha256:[0-9a-f]{64}", identity),
            "Invalid image ID")
    require(identity not in WITHDRAWN_IMAGES,
            "Withdrawn schema 115 image: choose a corrected package before restoring")


def digest(path):
    sha = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            sha.update(chunk)
    return sha.hexdigest()


def docker(*args):
    return subprocess.check_output(["docker", *args], text=True).strip()


def image_id(name):
    meta = docker("image", "inspect", "--format", "{{.Os}}/{{.Architecture}} {{.Id}}", "--", name)
    platform, identity = meta.split()
    require(platform == "linux/amd64", "Expected a Linux amd64 image")
    check_image(identity)
    return identity


def tag(kind, identity):
    return f"openemployee-offline/{kind}:{identity[7:]}"


def archive_ids(path, identity):
    """Docker's classic store names the config; containerd names the manifest."""
    def metadata(archive, name):
        member = archive.getmember(name)
        require(member.isfile() and member.size <= 1024 * 1024, "Invalid archive metadata")
        with archive.extractfile(member) as handle:
            return json.load(handle)

    with tarfile.open(path, "r:") as archive:
        entries = metadata(archive, "manifest.json")
        require(len(entries) == 1 and not entries[0].get("RepoTags"),
                "Expected a single untagged image")
        config = re.fullmatch(r"(?:blobs/sha256/([a-f0-9]{64})|([a-f0-9]{64})\.json)",
                              entries[0]["Config"])
        require(config, "Unrecognized Docker configuration digest")
        ids = {"sha256:" + (config[1] or config[2])}
        if "index.json" in archive.getnames():
            descriptors = metadata(archive, "index.json")["manifests"]
            require(len(descriptors) == 1, "Expected one OCI descriptor")
            annotations = descriptors[0].get("annotations", {})
            require(not ({"org.opencontainers.image.ref.name", "io.containerd.image.name"}
                         & annotations.keys()), "Unexpected image tag")
            descriptor = descriptors[0]["digest"]
            require(re.fullmatch(r"sha256:[a-f0-9]{64}", descriptor), "Invalid OCI digest")
            ids.add(descriptor)
        require(identity in ids, "Archive does not match the selected image")
        for candidate in ids:
            check_image(candidate)
        return ids


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def compose(images):
    config = json.loads(docker(
        "compose", "--env-file", os.devnull, "--profile", "*", "-f", str(ROOT / "compose.yaml"),
        "config", "--no-interpolate", "--no-normalize", "--no-path-resolution", "--format", "json",
    ))
    services = config["services"]
    require(set(services) == {"db", "api", "executor", "pdf", *WORKERS}, "Review the changed Compose service set")
    for name, service in services.items():
        kind = "database" if name == "db" else "runtime"
        service.pop("build", None)
        service["pull_policy"] = "never"
        service["image"] = tag(kind, images[kind])
        if name in WORKERS:
            require(service.get("profiles") == [WORKERS[name]] and service.get("command") == [name],
                    f"Unexpected profile or command for {name}")
        for mount in service.get("volumes", []):
            if mount["target"] == "/secrets/credential-key":
                mount.pop("volume", None)
                mount.update(type="bind", read_only=True, bind={"create_host_path": False})
    return {"services": services, "volumes": {"artifacts": {}, "database": {}, "pdf": {}}}


def examples(version):
    if version == 1:
        return {f"roles/{role}.json" for role in LEGACY_ROLES}
    require(version in range(2, VERSION + 1), "Unsupported release")
    return {
        f"{area}/{role}.json" for role in ROLES
        for area in ("roles", "replay", "qualification/reference")
    } | {f"onboarding/unfamiliar/{name}.json" for name in BRIEFS} | (
        {"roles/ledger-charges.wat"} if version >= 23 else set()
    )


def notice_files(terms, version):
    """Map image notices to release sources without reading the build checkout."""
    core, official = (CORE_TERMS, OFFICIAL_TERMS) if version >= 16 else (LEGACY_CORE, LEGACY_OFFICIAL)
    require(terms in (core, official), f"Unknown runtime license notice for bundle v{version}")
    files = {"LICENSE": "LICENSE"}
    if version >= 16:
        files["LICENSE-MIT"] = "LICENSE-MIT"
    if version >= 13:
        files.update({name: f"crates/app/assets/{path}" for name, path in ASSET_NOTICES.items()})
    if terms == official:
        files["ENTERPRISE-LICENSE"] = "enterprise/LICENSE"
    return files


def members(terms, version=VERSION):
    notices = set(notice_files(terms, version))
    if version >= 14:
        notices.add("database-migrations.json")
    if version <= 2:
        resources = set(LEGACY_FILES)
    elif version == 3:
        resources = set(V3_FILES) | set(V3_ROOT_FILES)
    elif version == 4:
        resources = set(V4_FILES) | set(V4_ROOT_FILES)
    elif version < 15:
        guides = {5: V5_FILES, 6: V6_FILES, 7: V7_FILES, 8: V8_FILES,
                  9: V9_FILES, 10: V10_FILES, 11: V11_FILES}
        resources = set(guides.get(version, V12_FILES)) | set(V5_ROOT_FILES)
    else:
        require(version in GUIDES_SINCE_V15, "Unsupported release")
        if version < 23:
            root_files = V15_ROOT_FILES
        elif version < 25:
            root_files = V23_ROOT_FILES
        elif version < 27:
            root_files = V25_ROOT_FILES
        elif version == 30:
            root_files = ROOT_FILES
        elif version < 30 or 31 <= version <= 35:
            root_files = V27_ROOT_FILES
        else:
            root_files = CURRENT_ROOT_FILES
        resources = set(GUIDES_SINCE_V15[version]) | set(root_files)
    return (resources | notices | {"compose.json", "helm-offline.json"} |
            examples(version) | {f"{kind}.tar" for kind in IMAGES})


def validate_migrations(rows):
    require(isinstance(rows, list) and rows, "Missing database migrations")
    prior = 0
    for row in rows:
        require(isinstance(row, dict) and set(row) == {"version", "sha384"}
                and type(row["version"]) is int and prior < row["version"] <= 2**63 - 1
                and isinstance(row["sha384"], str) and re.fullmatch(r"[0-9a-f]{96}", row["sha384"]),
                "Invalid or unordered database migrations")
        prior = row["version"]
    return rows


def source_migrations(*, deploy_root=None):
    directory = (deploy_root or ROOT).parent / "crates" / "store" / "migrations"
    require(directory.is_dir() and directory.resolve() == directory, "Missing or linked migration directory")
    rows = []
    for path in directory.glob("*.sql"):
        match = re.fullmatch(r"([0-9]+)_[a-z0-9_]+\.sql", path.name)
        require(match and path.is_file() and not path.is_symlink(), "Unexpected migration file")
        rows.append({"version": int(match[1]), "sha384": hashlib.sha384(path.read_bytes()).hexdigest()})
    return validate_migrations(sorted(rows, key=lambda row: row["version"]))


def image_migrations(runtime):
    raw = docker("run", "--rm", "--network", "none", "--pull", "never", "--read-only",
                 "--cap-drop=ALL", "--security-opt=no-new-privileges", runtime, "migration-inventory")
    embedded = validate_migrations(json.loads(raw))
    require(embedded == source_migrations(), "Runtime database migrations differ from the release source")
    return embedded


def notices(stage, runtime):
    labels = json.loads(docker("image", "inspect", "--format", "{{json .Config.Labels}}", runtime))
    terms = (labels or {}).get("org.opencontainers.image.licenses")
    # Pack only the current format. Only verify/load accept a historical version.
    files = notice_files(terms, VERSION)
    # Copy only the notices from the stopped image. Never execute the runtime to package it.
    container = docker("create", "--network", "none", "--pull", "never", runtime)
    try:
        for name, expected in files.items():
            path = stage / name
            docker("cp", f"{container}:/usr/share/doc/openemployee/{name}", str(path))
            require(not path.is_symlink() and path.is_file() and digest(path) == digest(ROOT.parent / expected),
                    f"Image notice does not match the release: {name}")
    finally:
        docker("rm", "-v", container)
    return terms


def resources(stage, *, deploy_root=None):
    # Keep the installation usable from the public Core export. The packer
    # never walks the source tree or follows an unreviewed directory link.
    root = deploy_root or ROOT
    for name in (*FILES, *CURRENT_ROOT_FILES, *examples(VERSION)):
        if name in FILES:
            source = root / name
        elif name in CURRENT_ROOT_FILES:
            source = root.parent / name
        else:
            source = root.parent / "fixtures" / name
        path = stage / name
        path.parent.mkdir(parents=True, exist_ok=True)
        require(source.resolve() == source and source.is_file(), f"Missing or linked resource: {name}")
        if name.endswith(".md"):
            text = source.read_text(encoding="utf-8")
            text = (text.replace("](../schemas/", "](schemas/")
                    .replace("](../crates/app/src/execute/github.graphql)", "](crates/app/src/execute/github.graphql)")
                    .replace("](../deploy/", "](../")
                    .replace("](../fixtures/onboarding/unfamiliar)", "](onboarding/unfamiliar)")
                    .replace("](../fixtures/roles/", "](roles/")
                    .replace("fixtures/replay/", "replay/")
                    .replace("deploy/postgres-vector.sql", "postgres-vector.sql")
                    .replace("deploy/compose.transcription.yaml", "compose.transcription.yaml")
                    .replace("deploy/compose.yaml", "compose.json")
                    .replace("deploy/helm/openemployee", "helm/openemployee"))
            path.write_text(text, encoding="utf-8")
        else:
            shutil.copyfile(source, path)


def pack(folder, runtime, database, profile="pgvector"):
    require(not folder.exists() and not folder.is_symlink(), "Choose a new bundle directory")
    images = {"runtime": image_id(runtime), "database": image_id(database)}
    with tempfile.TemporaryDirectory(prefix=".oe-pack-", dir=folder.parent) as scratch:
        stage = Path(scratch) / "bundle"
        stage.mkdir(mode=0o700)
        resources(stage)
        terms = notices(stage, images["runtime"])
        write_json(stage / "database-migrations.json", image_migrations(images["runtime"]))
        write_json(stage / "compose.json", compose(images))
        repo, version = tag("runtime", images["runtime"]).split(":")
        write_json(stage / "helm-offline.json", {
            "image": {"repository": repo, "tag": version, "pullPolicy": "Never"}
        })
        for kind, identity in images.items():
            # Save by ID, so loading cannot retag an operator's existing image.
            subprocess.run(["docker", "image", "save", "--output", str(stage / f"{kind}.tar"), identity], check=True)
            archive_ids(stage / f"{kind}.tar", identity)
        write_json(stage / "manifest.json", {
            "version": VERSION, "images": images, "licenses": terms, "database_profile": profile,
            "files": {name: digest(stage / name) for name in members(terms)}
        })
        stage.rename(folder)
    print("Manifest SHA-256:", digest(folder / "manifest.json"))
    print("Loader SHA-256:", digest(folder / "offline.py"))


def verify(folder, expected):
    manifest = folder / "manifest.json"
    require(manifest.is_file() and not manifest.is_symlink(), "Missing manifest")
    require(digest(manifest) == expected, "Manifest does not match the trusted digest")
    data = json.loads(manifest.read_text(encoding="utf-8"))
    version = data["version"]
    require(type(version) is int and version in range(1, VERSION + 1) and set(data["images"]) == set(IMAGES),
            "Unsupported release")
    for identity in data["images"].values():
        check_image(identity)
    if version >= 3:
        require(data.get("database_profile") in DATABASES, "Missing or unknown database profile")
    # Older v1 Community bundles predate the licenses field.
    require(version == 1 or "licenses" in data, "Missing license notice")
    allowed = members(data.get("licenses", LEGACY_CORE), version)
    # The earlier release branch shipped a second v27 inventory. Its gate
    # schema replaced both workspace guides; never accept a partial mixture.
    if version == 27 and "schemas/release-gate-v1.json" in data["files"]:
        allowed = allowed.difference({"preview-gateway.md", "workspace-controller.md"})
        allowed.add("schemas/release-gate-v1.json")
    # The tracker v30 and the main-line v30 are distinct inventories.
    if version == 30 and "linear-issue-creation.md" in data["files"]:
        allowed.remove("schemas/release-gate-v1.json")
        allowed.add("linear-issue-creation.md")
    # The first v36 bundles predate the swarm schema. Accept either exact
    # signed inventory, never a missing file declared in its manifest.
    if (version == 36 and "schemas/swarm-v1.json" not in data["files"]
            and not (folder / "schemas/swarm-v1.json").exists()):
        allowed.remove("schemas/swarm-v1.json")
    require(set(data["files"]) == allowed, "Unexpected release contents")
    for path in folder.rglob("*"):
        require(not path.is_symlink(), "Unexpected symlink")
        if not path.is_dir():
            require(path == manifest or path.relative_to(folder).as_posix() in allowed,
                    "Unexpected bundle member")
    for name, sha in data["files"].items():
        path = folder / name
        require(path.is_file() and digest(path) == sha, f"Missing or damaged file: {name}")
    if version >= 14:
        validate_migrations(json.loads((folder / "database-migrations.json").read_text(encoding="utf-8")))
    print("Verified all files against the trusted manifest.")
    return data["images"]


def load(folder, images):
    accepted = {}
    for kind, identity in images.items():
        accepted[kind] = archive_ids(folder / f"{kind}.tar", identity)
        ref = tag(kind, identity)
        existing = docker("image", "ls", "--quiet", "--no-trunc", "--filter", f"reference={ref}")
        require(not existing or existing in accepted[kind], f"Refusing to replace {ref}")
    for kind, identity in images.items():
        subprocess.run(["docker", "image", "load", "--input", str(folder / f"{kind}.tar")], check=True)
        match = None
        for candidate in sorted(accepted[kind]):
            result = subprocess.run(
                ["docker", "image", "inspect", "--format", "{{.Id}}", "--", candidate],
                text=True, capture_output=True, check=False,
            )
            if result.returncode == 0 and result.stdout.strip() == candidate:
                require(match is None, "Ambiguous imported image")
                match = candidate
        require(match and image_id(match) == match, "Unexpected imported image")
        ref = tag(kind, identity)
        existing = docker("image", "ls", "--quiet", "--no-trunc", "--filter", f"reference={ref}")
        require(not existing or existing == match, f"Refusing to replace {ref}")
        if not existing:
            docker("image", "tag", match, ref)
        require(image_id(ref) == match, "Loaded image tag mismatch")
        print("Ready:", ref)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    build = commands.add_parser("pack")
    build.add_argument("directory", type=Path)
    build.add_argument("--image", required=True, help="Local application image to export")
    build.add_argument("--database-profile", choices=DATABASES, default="pgvector",
                       help="PostgreSQL 16 runtime: pgvector (default) or lexical")
    build.add_argument("--database-image", help="Override the selected profile's local PostgreSQL image")
    for cmd in ("verify", "load"):
        action = commands.add_parser(cmd)
        action.add_argument("directory", type=Path)
        action.add_argument("--digest", required=True, help="Trusted manifest SHA-256")
    args = parser.parse_args()
    if args.command == "pack":
        pack(args.directory, args.image, args.database_image or DATABASES[args.database_profile],
             args.database_profile)
    else:
        images = verify(args.directory, args.digest)
        if args.command == "load":
            load(args.directory, images)


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, TypeError, ValueError, tarfile.TarError, subprocess.CalledProcessError) as error:
        sys.exit(f"Offline bundle: {error}")
