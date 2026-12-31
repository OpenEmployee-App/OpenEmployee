#!/usr/bin/env python3
"""Prepare only the four public Firebase Android resource values for Work Desk."""
import argparse
import json
import os
from pathlib import Path
import re
import xml.etree.ElementTree as ET

APP = "app.openemployee.mobile"
ROOT = Path(__file__).resolve().parents[2]


def unique(fields):
    obj = {}
    for key, value in fields:
        if key in obj or key in {"private_key", "private_key_id", "client_secret", "refresh_token"}:
            raise ValueError("Unexpected secret or duplicate field.")
        obj[key] = value
    return obj


def client_resources(raw, project):
    if not raw or len(raw) > 262144 or b"PRIVATE KEY" in raw:
        raise ValueError("Invalid Firebase client file.")
    try:
        config = json.loads(raw, object_pairs_hook=unique)
        metadata = config["project_info"]
        sender = metadata["project_number"]
        if (metadata["project_id"] != project or not re.fullmatch(r"[a-z][a-z0-9-]{4,28}[a-z0-9]", project)
                or not re.fullmatch(r"[1-9][0-9]{0,19}", sender)):
            raise ValueError
        client, = [item for item in config["client"]
                   if item["client_info"].get("android_client_info", {}).get("package_name") == APP]
        app_id = client["client_info"]["mobilesdk_app_id"]
        key, = client["api_key"]
        api_key = key["current_key"]
        if (not re.fullmatch(r"1:" + sender + r":android:[0-9a-f]{8,64}", app_id)
                or not re.fullmatch(r"AIza[A-Za-z0-9_-]{35}", api_key)):
            raise ValueError
    except (TypeError, KeyError, ValueError, AttributeError, RecursionError):
        # Never echo parse errors, invalid values or account credentials.
        raise ValueError("Expected one matching Android client, project and public API key.") from None

    resources = ET.Element("resources")
    for name, value in (("google_app_id", app_id), ("project_id", project),
                        ("gcm_defaultSenderId", sender), ("google_api_key", api_key)):
        ET.SubElement(resources, "string", {"name": name, "translatable": "false"}).text = value
    ET.indent(resources)
    return ET.tostring(resources, encoding="utf-8", xml_declaration=True) + b"\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("client", type=Path, help="Firebase Android google-services.json, not an IAM key")
    parser.add_argument("--project", required=True, help="Expected Firebase project ID")
    parser.add_argument("--output", type=Path, required=True, help="New private resource directory")
    args = parser.parse_args()
    os.umask(0o077)
    if (args.client.is_symlink() or not args.client.is_file() or args.client.resolve().is_relative_to(ROOT)
            or args.output.is_symlink() or args.output.resolve().is_relative_to(ROOT)):
        parser.error("Use an external client file and a new output directory outside the checkout.")
    try:
        with args.client.open("rb") as source:
            xml = client_resources(source.read(262145), args.project)
        args.output.mkdir(mode=0o700)
        values = args.output / "values"
        values.mkdir(mode=0o700)
        with (values / "openemployee_firebase.xml").open("xb") as target:
            target.write(xml)
    except (ValueError, OSError):
        parser.error("Check the Android client, expected project ID and new private output path.")
    print("Prepared the Android messaging resources. No provider request sent.")


if __name__ == "__main__":
    main()
