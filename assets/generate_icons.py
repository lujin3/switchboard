"""Regenerate the committed ICOs with python3 and rsvg-convert."""
from pathlib import Path
import struct
import subprocess

ROOT = Path(__file__).resolve().parent
SIZES = (16, 24, 32, 48, 64, 256)


def build(name, source):
    source_bytes = (ROOT / source).read_bytes()
    directory, images = bytearray(), bytearray()
    for n in SIZES:
        data = subprocess.run(["rsvg-convert", "-w", str(n), "-h", str(n)],
                              input=source_bytes, capture_output=True, check=True).stdout
        directory.extend(struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32,
                                     len(data), 6 + 16 * len(SIZES) + len(images)))
        images.extend(data)
    (ROOT / (name + ".ico")).write_bytes(struct.pack("<HHH", 0, 1, len(SIZES)) + directory + images)


if __name__ == "__main__":
    for name, source in (("app", "icon.svg"), ("on", "tray-on.svg"), ("off", "tray-off.svg")):
        build(name, source)
