#!/usr/bin/env python3
"""Create ephemeral TLS material for the debug-only loopback acceptance build."""
import argparse
import os
from pathlib import Path
import subprocess

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("path", type=Path)
root = parser.parse_args().path.resolve()
if root.exists() or root.is_relative_to(Path(__file__).resolve().parents[3]):
    parser.error("Choose a new private path outside the checkout.")
os.umask(0o077)
resources = root / "res"
(resources / "raw").mkdir(parents=True)
(resources / "xml").mkdir()
subprocess.run(["openssl","req","-x509","-newkey","rsa:2048","-nodes","-days","2",
    "-subj","/CN=OpenEmployee Device Fixture","-addext","subjectAltName=IP:127.0.0.1",
    "-keyout",root/"loopback.key","-out",resources/"raw/loopback.pem"], check=True, stderr=subprocess.DEVNULL)
(root / "AndroidManifest.xml").write_text("""<manifest xmlns:android="http://schemas.android.com/apk/res/android">
    <application android:networkSecurityConfig="@xml/device_check" />
</manifest>
""")
(resources / "xml/device_check.xml").write_text("""<network-security-config>
    <domain-config cleartextTrafficPermitted="false">
        <domain includeSubdomains="false">127.0.0.1</domain>
        <trust-anchors><certificates src="@raw/loopback" /></trust-anchors>
    </domain-config>
</network-security-config>
""")
(root / "debug.init.gradle").write_text("""gradle.beforeProject { project ->
    if (project.path == ':app') {
        project.pluginManager.withPlugin('com.android.application') {
            def fixture = new File(System.getenv('OE_DEVICE_TLS'))
            project.android.sourceSets.debug.manifest.srcFile(new File(fixture, 'AndroidManifest.xml'))
            project.android.sourceSets.debug.res.srcDir(new File(fixture, 'res'))
        }
    }
}
""")
print("Generated a one-use HTTPS fixture for the debug source set.")
