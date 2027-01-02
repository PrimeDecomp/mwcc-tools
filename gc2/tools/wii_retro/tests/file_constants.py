#!/usr/bin/env python3
"""Check which folded constants a Wii compiler keeps, and their order in the read-only data."""

import argparse
import struct
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
SOURCE = """\
static const float kUsed = 1.25f;
static const float kUnused = 2.5f;
static const int kUnusedInt = 182;
namespace Names { static const float kNested = 3.5f; }
template<class T> struct Traits { static const int kMember = 7; };
struct Class { static const int kMember = 9; };
float use(float value) {
    static const float kLocal = 4.5f;
    return value * kUsed + kLocal + Traits<int>::kMember + Class::kMember;
}
"""
C_SOURCE = """\
static const char kKey = 'h';
static const float kUnused = 2.5f;
const void* key(void) { return &kKey; }
"""
POINTER_SOURCE = """\
static const char* const kUnusedName = "unused";
static const char* const kName = "used";
static const float kUnusedTable[2] = { 1.0f, 2.0f };
const char* use() { return kName; }
"""
KEPT = ["kUsed", "kUnused", "kUnusedInt", "kNested"]
FLAGS = ("-nodefaults", "-proc", "gekko", "-lang=c++", "-Cpp_exceptions", "off", "-RTTI", "off",
         "-fp", "hardware", "-sdata", "0", "-sdata2", "0", "-O4,p", "-inline", "auto")


def local_constants(path):
    """Return the named local read-only objects in section order."""
    data = path.read_bytes()
    offset, = struct.unpack_from(">I", data, 0x20)
    count, names_index = struct.unpack_from(">HH", data, 0x30)
    sections = [struct.unpack_from(">10I", data, offset + index * 40) for index in range(count)]

    def string(section, position):
        start = sections[section][4] + position
        return data[start:data.index(b"\0", start)].decode("ascii")

    names = [string(names_index, section[0]) for section in sections]
    table = sections[names.index(".symtab")]
    found = []
    for position in range(table[4], table[4] + table[5], 16):
        name, value, _, info, _, section = struct.unpack_from(">IIIBBH", data, position)
        label = string(table[6], name)
        if section < count and names[section] in (".rodata", ".sdata2") and info == 1 and not label.startswith("@"):
            found.append((value, label.partition("__")[0]))
    return [label for _, label in sorted(found)]


def check(args):
    compiler = args.compiler.resolve(strict=True)
    args.out_dir.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="run-", dir=args.out_dir.resolve()))
    source = work / "constants.cpp"
    source.write_text(SOURCE, encoding="ascii")
    c_source = work / "constants.c"
    c_source.write_text(C_SOURCE, encoding="ascii")
    for mode in ("off", "file"):
        output = work / f"ipa-{mode}.o"
        ipa = ("-ipa", "file") if mode == "file" else ()
        subprocess.run([str(compiler), *FLAGS, *ipa, "-c", str(source), "-o", str(output)], cwd=work, check=True)
        found = local_constants(output)
        if found[:len(KEPT)] != KEPT or any("kMember" in label for label in found):
            raise ValueError(f"IPA {mode}: unexpected constants {found}; see {work}")
        c_output = work / f"c-ipa-{mode}.o"
        c_flags = ["-lang=c" if flag == "-lang=c++" else flag for flag in FLAGS]
        subprocess.run([str(compiler), *c_flags, *ipa, "-c", str(c_source), "-o", str(c_output)],
                       cwd=work, check=True)
        found = local_constants(c_output)
        if found != ["kKey"]:
            raise ValueError(f"IPA {mode}: unexpected C constants {found}; see {work}")
    pointer_source = work / "pointers.cpp"
    pointer_source.write_text(POINTER_SOURCE, encoding="ascii")
    for threshold, expected in (("0", ["kUnusedName", "kName"]), ("4", ["kName"])):
        output = work / f"pointers-{threshold}.o"
        subprocess.run([str(compiler), *FLAGS, "-ipa", "file", "-sdata", threshold, "-sdata2", threshold,
                        "-c", str(pointer_source), "-o", str(output)], cwd=work, check=True)
        found = local_constants(output)
        if found != expected:
            raise ValueError(f"small data {threshold}: unexpected pointers {found}; see {work}")
    print(f"Matched file-scope constants with and without file IPA in {work}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=ROOT / "build/Wii_Dev_2008/mwcceppc.exe")
    parser.add_argument("--out-dir", type=Path, default=ROOT / "build/wii-retro-tests/file-constants")
    args = parser.parse_args()
    try:
        check(args)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Wii file-scope constants: {error}\n")


if __name__ == "__main__":
    main()
