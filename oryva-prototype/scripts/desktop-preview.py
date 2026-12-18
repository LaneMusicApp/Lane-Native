"""Package only the tested Native binary and tracked UI assets on CI."""
import hashlib
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import zipfile


def main():
    if sys.platform not in ("win32", "darwin"):
        raise SystemExit("Use the Windows or macOS preview runner")
    mac = sys.platform == "darwin"
    root = Path(__file__).resolve().parents[1]
    binary = root / "target/release" / ("oryva-native" if mac else "oryva-native.exe")
    version = subprocess.check_output([binary, "--version"], text=True)
    if "Native 2.0.0-dev;" not in version or os.environ["GITHUB_SHA"][:12] not in version:
        raise SystemExit("Refusing to package a mismatched client")
    output = root / "target/preview"
    output.mkdir(exist_ok=False)
    archive = output / "Oryva-Native-dev.zip"
    base = "Oryva Native.app/Contents/MacOS/" if mac else "Oryva Native/"
    assets = subprocess.check_output(
        ["git", "ls-files", "-z", "--", "oryva-ui/assets"], cwd=root
    ).decode().split("\0")
    with zipfile.ZipFile(archive, "x", compression=zipfile.ZIP_DEFLATED) as package:
        package.write(binary, base + binary.name)
        for path in filter(None, assets):
            package.write(root / path, base + path.removeprefix("oryva-ui/"))
        if mac:
            package.writestr("Oryva Native.app/Contents/Info.plist", plistlib.dumps({
                "CFBundleExecutable": binary.name,
                "CFBundleIdentifier": "app.oryva.nativepreview",
                "CFBundleName": "Oryva Native",
                "CFBundlePackageType": "APPL",
                "CFBundleShortVersionString": "2.0.0",
                "CFBundleVersion": os.environ["GITHUB_RUN_NUMBER"],
                "NSHighResolutionCapable": True,
            }))
    with zipfile.ZipFile(archive) as package:
        if package.testzip() is not None:
            raise SystemExit("Archive verification failed")
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    (output / "SHA256SUMS").write_text(f"{digest}  {archive.name}\n", encoding="ascii")


if __name__ == "__main__":
    main()
