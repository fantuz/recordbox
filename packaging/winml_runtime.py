"""Fetch the Windows x64 Windows ML runtime and its notices from a pinned Microsoft NuGet package (#86).

The package carries Windows ML's ONNX Runtime, the execution-provider catalog
(Microsoft.Windows.AI.MachineLearning.dll) and DirectML for the Radeon fallback.
Its license (license.txt) allows redistributing these files with an application,
under the conditions in its section 5.
"""
import argparse
import hashlib
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.request import urlopen
from zipfile import ZipFile
import shutil

PACKAGES = {
    ("microsoft.windows.ai.machinelearning", "2.6.93", "219bd7862a617f63f95e598c1c7e3b7c21c1e0fa28bf54ff9e6484d72ff6eba6"): {
        "runtimes/win-x64/native/onnxruntime.dll": ("onnxruntime.dll", "be92027b29e6336605f481448e62d65eb182e396cffc01251508aa8d027822e4"),
        "runtimes/win-x64/native/Microsoft.Windows.AI.MachineLearning.dll": ("Microsoft.Windows.AI.MachineLearning.dll", "a10d8b8ab76ffd8d4a74698413b36aec0d4e6db143f9a9030369839f6097d01b"),
        "runtimes/win-x64/native/DirectML.dll": ("DirectML.dll", "f81905a5feb4dfbae53a07da8b82ea9c52103a60a6d69ed747d84101c6b9c7cf"),
        "license.txt": ("WindowsML-LICENSE.txt", "49ebddb80055d5a634b9a0b5f517b1e619e45379668e15be90b89fec2fe71bd3"),
        "ThirdPartyNotices.txt": ("WindowsML-ThirdPartyNotices.txt", "c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622"),
    },
}

FILES = dict(entry for members in PACKAGES.values() for entry in members.values())
LIBRARIES = tuple(name for name in FILES if name.endswith(".dll"))


def digest(path):
    with path.open("rb") as data:
        return hashlib.file_digest(data, "sha256").hexdigest()


def verify(root, packaged=False):
    """Check the runtime files. In a packaged archive the libraries sit beside recordbox.exe
    under lower-case names (Windows matches them case-insensitively) and the licence texts are
    in runtime-notices/."""
    for name, expected in FILES.items():
        folder = root / ("runtime-notices" if packaged and name not in LIBRARIES else "")
        path = folder / name
        if packaged and not path.exists() and folder.is_dir():
            path = next((p for p in folder.iterdir() if p.name.lower() == name.lower()), path)
        if not path.is_file() or path.is_symlink() or digest(path) != expected:
            raise ValueError(f"Missing or incorrect Windows ML runtime file: {name}")


def fetch(output):
    output.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=output) as temporary:
        staging = Path(temporary)
        for (package, version, expected), members in PACKAGES.items():
            file = staging / f"{package}.{version}.nupkg"
            url = f"https://api.nuget.org/v3-flatcontainer/{package}/{version}/{file.name}"
            with urlopen(url, timeout=180) as source, file.open("wb") as dest:
                shutil.copyfileobj(source, dest)
            if digest(file) != expected:
                raise ValueError(f"Unexpected SHA-256 for {file.name}")
            with ZipFile(file) as archive:
                for member, (name, _) in members.items():
                    (staging / name).write_bytes(archive.read(member))
        verify(staging)
        for name in FILES:
            (staging / name).replace(output / name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    fetch(parser.parse_args().directory)
