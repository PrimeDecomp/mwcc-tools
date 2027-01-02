#!/usr/bin/env python3
"""Check Gekko paired saves and restores in both Wii development profiles."""

import argparse
import struct
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
SOURCE = """\
extern "C" float sample(float);
extern "C" float range(float lo, float hi) { return lo + (hi - lo) * sample(lo); }
extern "C" void pair(float* p, float x, float y) { *p = sample(x) * x + y; }
"""
FLAGS = ("-nodefaults", "-proc", "gekko", "-fp", "hardware", "-Cpp_exceptions", "off",
         "-O4,p", "-inline", "auto", "-fp_contract", "off")

# The second window distinguishes the standalone profile from -schedule off.
# range: fsubs, fmuls, fadds versus the psq_l/lfd restore of f31.
# pair: fmr f31 versus the second stfd/psq_st and the save of r31.
DEV_2008 = ("ec1ff028 e3e10028 cbe10020 ec000072 ec3e002a",
            "ffe01090 dbc10010 f3c10018 ffc00890 93e1000c")
DEV_2007 = ("ec1ff028 ec000072 ec3e002a e3e10028 cbe10020",
            "dbc10010 f3c10018 ffc00890 ffe01090 93e1000c")


def check(compiler, work, windows):
    output = work / "schedule.o"
    subprocess.run([str(compiler.resolve(strict=True)), *FLAGS, "-c", "schedule.cpp", "-o", str(output)],
                   cwd=work, check=True)
    data = output.read_bytes()
    offset, = struct.unpack_from(">I", data, 0x20)
    count, = struct.unpack_from(">H", data, 0x30)
    sections = (struct.unpack_from(">10I", data, offset + i * 40) for i in range(count))
    text = [data[s[4]:s[4] + s[5]] for s in sections if s[1] == 1 and s[2] & 4]
    for name, window in zip(("range", "pair"), windows):
        if sum(section.count(bytes.fromhex(window)) for section in text) != 1:
            raise ValueError(f"{compiler}: unexpected {name} schedule in {output}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dev-2008", type=Path, default=ROOT / "build/Wii_Dev_2008/mwcceppc.exe")
    parser.add_argument("--dev-2007", type=Path, default=ROOT / "build/Wii_Dev_2007/mwcceppc.exe")
    parser.add_argument("--out-dir", type=Path, default=ROOT / "build/wii-retro-tests/paired-schedule")
    args = parser.parse_args()
    try:
        args.out_dir.mkdir(parents=True, exist_ok=True)
        for compiler, windows in ((args.dev_2008, DEV_2008), (args.dev_2007, DEV_2007)):
            work = Path(tempfile.mkdtemp(prefix="run-", dir=args.out_dir.resolve()))
            (work / "schedule.cpp").write_text(SOURCE, encoding="ascii")
            check(compiler, work, windows)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Paired schedule: {error}\n")
    print("Verified paired saves and restores in both Wii development profiles")


if __name__ == "__main__":
    main()
