#!/usr/bin/env python3
"""Check that file IPA leaves an implicit copy constructor at its first reference."""

import argparse
import struct
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
# Holder's inline constructor makes the implicit copy of Values available before
# Owner's constructor, which first refers to a class-template constructor.
SOURCE = """\
extern int gValue;
extern void Touch(void*);
struct Element {
    Element(const Element& other) : value(other.value) { Touch(this); Touch(this); }
    int value;
};
struct Values { Element first, second, third; };
extern const Values& GetValues();
template<class T> struct Pointer {
    Pointer(T* value) : value(value) { Touch(this); Touch(this); Touch(this); }
    T* value;
};
struct Holder {
    Holder() : values(GetValues()) { Touch(this); Touch(this); Touch(this); }
    Values values;
};
struct Tail {
    Tail(int value) : value(value) { Touch(this); Touch(this); Touch(this); }
    int value;
};
struct Owner {
    Owner(const Values& values);
    Pointer<int> pointer;
    Values values;
    Tail tail;
    Holder holder;
};
#pragma dont_inline on
Owner::Owner(const Values& other) : pointer(&gValue), values(other), tail(3) {}
"""
FLAGS = ("-nodefaults", "-proc", "gekko", "-lang=c++", "-Cpp_exceptions", "off", "-RTTI", "off",
         "-fp", "hardware", "-O4,p", "-inline", "auto", "-ipa", "file")
ORDER = ["__ct__5OwnerFRC6Values", "__ct__6ValuesFRC6Values", "__ct__4TailFi", "__ct__6HolderFv",
         "__ct__10Pointer<i>FPi"]


def functions(path):
    """Return the defined functions in text order."""
    data = path.read_bytes()
    offset, = struct.unpack_from(">I", data, 0x20)
    count, = struct.unpack_from(">H", data, 0x30)
    sections = [struct.unpack_from(">10I", data, offset + index * 40) for index in range(count)]
    table = next(section for section in sections if section[1] == 2)
    found = []
    for position in range(table[4], table[4] + table[5], 16):
        name, value, _, info, _, section = struct.unpack_from(">IIIBBH", data, position)
        if info & 0xF == 2 and 0 < section < count:
            start = sections[table[6]][4] + name
            found.append((section, value, data[start:data.index(b"\0", start)].decode("ascii")))
    return [name for _, _, name in sorted(found)]


def check(args):
    compiler = args.compiler.resolve(strict=True)
    args.out_dir.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="run-", dir=args.out_dir.resolve()))
    source = work / "copy.cpp"
    source.write_text(SOURCE, encoding="ascii")
    output = work / "copy.o"
    subprocess.run([str(compiler), *FLAGS, "-c", str(source), "-o", str(output)], cwd=work, check=True)
    found = [name for name in functions(output) if name in ORDER]
    if found != ORDER:
        raise ValueError(f"unexpected function order {found}; see {work}")
    print(f"Matched the copy constructor's position in {work}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=ROOT / "build/Wii_Dev_2008/mwcceppc.exe")
    parser.add_argument("--out-dir", type=Path, default=ROOT / "build/wii-retro-tests/copy-constructor-order")
    args = parser.parse_args()
    try:
        check(args)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Wii copy constructor order: {error}\n")


if __name__ == "__main__":
    main()
