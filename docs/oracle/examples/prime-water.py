#!/usr/bin/env python3
"""Write source_search plans and a source_index query for Prime USA v1.088."""

import argparse
import json
import subprocess
from pathlib import Path


VERSION = "GC_1_3_2"
WATER = "SetupGridClipping__12CScriptWaterFR13CStateManageri"
DOLL = "Update__13CGameCubeDollFf"
MAG = "float mag = 2.f * zDiff + gkFluidMaxCrest;"


def load_unit(cli, prime, unit):
    args = [cli, "call", "unit.load", f"unit=main/{unit}", "--project", str(prime)]
    entry = json.loads(subprocess.check_output(args))["unit"]
    target = entry["target_path"]
    if not target or "GM8E01_00" not in Path(target).parts or entry["version"] != VERSION:
        raise ValueError(f"{unit} must use GM8E01_00 and GC/1.3.2")
    entry["source"] = (Path(entry["directory"]) / entry["source"].replace("\\", "/")).resolve()
    return entry


def ordinary_declarations(source):
    newline = b"\r\n" if b"\r\n" in source else b"\n"
    indent = newline + b" " * 10
    declarations = indent.join(
        (b"bool allIntersect;", b"int l;", b"int k;", b"bool allClear;",
         b"allClear = true;", b"allIntersect = true;")
    )
    for find, replacement in (
        (declarations, indent.join((b"bool allClear = true;", b"bool allIntersect = true;"))),
        (b"for (k = curTileY;", b"for (int k = curTileY;"),
        (b"for (l = curTileX;", b"for (int l = curTileX;"),
    ):
        if source.count(find) != 1:
            raise ValueError(f"expected exactly one declaration anchor {find!r}")
        source = source.replace(find, replacement)
    if source.count(MAG.encode()) != 1:
        raise ValueError("expected exactly one mag declaration")
    return source


def window(*instructions, offset=None):
    return {
        "offset": offset,
        "instructions": [
            {"word": word} if isinstance(word, int) else word for word in instructions
        ],
    }


def register_word(word, mask, field, name="selected", **extra):
    return {"word": word, "mask": mask, "registers": {field: name}, **extra}


def make_plan(unit, oracle_root, source, link, checks, transformations):
    return {
        "format_version": 1,
        "build": {
            "oracle_root": str(oracle_root),
            "working_directory": unit["directory"],
            "source": str(source),
            "version": VERSION,
            "flags": unit["flags"],
            "traces": {"backend": True, "stages": True, "locals": True, "cse": True, "names": True},
            "timeout_seconds": 180,
        },
        "contract": {
            "format_version": 1,
            "selection": {"link": link, "class": 4, "round": 0},
            "objective": {"kind": "instruction_patterns", "checks": checks},
            "relocations": [],
            "purpose": "mechanism_reproducer",
        },
        "transformations": transformations,
        "maximum_depth": 1 if transformations else 0,
        "generation_limit": 1 + len(transformations),
        "target": {"object": unit["target_path"], "link": link},
    }


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", default="mwcc-tools")
    parser.add_argument("--prime", type=Path, required=True)
    parser.add_argument("--oracle-root", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    prime, oracle_root, out = (path.resolve() for path in (args.prime, args.oracle_root, args.output))
    water = load_unit(args.cli, prime, "MetroidPrime/ScriptObjects/CScriptWater")
    doll = load_unit(args.cli, prime, "MetroidPrime/CGameCubeDoll")
    out.mkdir(parents=True, exist_ok=True)
    ordinary = out / "ordinary" / water["source"].name
    ordinary.parent.mkdir(exist_ok=True)
    ordinary.write_bytes(ordinary_declarations(water["source"].read_bytes()))

    # BGE with a +12 displacement, allowing a different CR field.
    branch = {"word": 0x4080000C, "mask": 0xFFE3FFFF}
    selected_float = register_word(0xC0000000, 0xFC00FFFF, "A")
    water_checks = {
        "retail_saved_registers": [
            window(0x7C7F1B78, 0x7C9C2378, 0x7CBD2B78, offset=0x44),
            window(0xC03F0144, 0xC01F0138, {"word": 0x7FC00214, "mask": 0xFFFF07FF}),
            window(0x7C00F3D6, 0x901F02D0),
        ],
        "two_clamp_arms": [
            window(
                branch,
                register_word(0x38000000, 0xFC1FFFFF, "D",
                              relocation={"kind": 109, "data_word": 0x42F00000}),
                0x48000008,
                register_word(0x38010018, 0xFC1FFFFF, "D"),
                register_word(0x3C000000, 0xFC1FFFFF, "D", "filter_high",
                              relocation={"kind": 6}),
                selected_float,
            )
        ],
    }
    reference = {
        "id": "reference",
        "family": "mag-declaration",
        "precondition": "Use the same ordinary patch scan in both candidates.",
        "edits": [{"find": MAG, "replacement": "const float& mag = 2.f * zDiff + gkFluidMaxCrest;"}],
    }
    write_json(out / "water-plan.json", make_plan(water, oracle_root, ordinary, WATER, water_checks, [reference]))

    doll_checks = {
        "two_clamp_arms": [
            window(
                branch,
                register_word(0x38010008, 0xFC1FFFFF, "D"),
                0x48000008,
                register_word(0x38000000, 0xFC1FFFFF, "D",
                              relocation={"kind": 109, "data_word": 0x3F800000}),
                selected_float,
            )
        ],
    }
    doll_plan = make_plan(doll, oracle_root, doll["source"], DOLL, doll_checks, [])
    write_json(out / "doll-plan.json", doll_plan)
    write_json(out / "doll-query.json", {
        "format_version": 1,
        "version": VERSION,
        "class": 4,
        "round": 0,
        "objective": doll_plan["contract"]["objective"],
        "relocations": [],
    })


if __name__ == "__main__":
    main()
