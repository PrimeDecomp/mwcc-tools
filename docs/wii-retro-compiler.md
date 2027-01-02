# Wii development profiles

These native builds relink stock Wii 1.0RC1 with compiler behavior inferred from shipped games.
The years label target generations. The original compiler revisions remain unknown.

| Target | Use | Implicit GQR0 on Gekko paired loads and stores |
| --- | --- | --- |
| `Wii_Dev_2007` | Standalone Corruption | Retain the system-register side effect |
| `Wii_Dev_2008` | Echoes Wii and Corruption Trilogy | Keep RC1's exception for GQR0 |

Both profiles use the same scheduler. The formatter determines which register dependencies it sees.
See the [scheduling evidence](wii-retro-compiler-research.md#corruption-lua-lzo-and-compiler-scheduling).

## Build

Build `mwcc-tools` from this checkout and put it on PATH with uv, Clang, LLD (`lld-link`) and
Ninja. Place the stock compiler and runtime as described in [BUILDING.md](../BUILDING.md#wii-development-profiles).
Configure one target at a time. Each configure command rewrites `build.ninja`.

```sh
mwcc-tools configure --version Wii_Dev_2007
ninja Wii_Dev_2007
mwcc-tools configure --version Wii_Dev_2008
ninja Wii_Dev_2008
```

Each `build/<version>/` contains `mwcceppc.exe` and its required `lmgr8c.dll`.
To migrate from `Wii_Retro`, use `Wii_Dev_2008` in configure commands, Ninja targets
and compiler paths. Its new banner changes the executable hash. Existing game deltas
remain pinned to the binaries they were generated from. For a custom output directory,
run the [direct linker](wii-retro-echoes.md#install-the-compiler) with an explicit `--version`.

## Patch configuration

Edit the `patches` object in [2007](../config/Wii_Dev_2007/config.json) or
[2008](../config/Wii_Dev_2008/config.json) and rebuild the corresponding target.
The [shared manifest](../config/Wii_Dev/patches.json) lists the C sources and headers.
Every switch requires a boolean. The linker rejects missing or unknown switches.

| Switch | 2007 | 2008 | Effect when enabled |
| --- | --- | --- | --- |
| `struct_copy_alignment` | true | true | Use declared alignment for non-local copy operands |
| `destroy_loop_pretest` | true | true | Fold redundant destroy-loop entry guards |
| `aggregate_copy_scheduling` | true | true | Preserve memory ordering within aggregate copies |
| `keep_gqr0_side_effects` | true | false | Retain the implicit GQR0 dependency |

Other recovered routines and coupled patches remain shared. Disabling all four switches
does not produce stock RC1. Keep experiments in a separate output directory when comparing
variants and record the profile, source revision and host toolchain with each generated delta.

## Versioned game deltas

Consumers can pin a BSDIFF40 delta against the stock RC1 executable. Version the delta
independently of the profile and bump the suffix when replacing a published artifact.
For example, after building both targets, run this from the checkout with Python and
`bsdiff4==1.4.4`. The native build itself does not require this package.

```python
from pathlib import Path
import bsdiff4

stock = Path("build/compilers/Wii/1.0RC1/mwcceppc.exe").read_bytes()
for year in (2007, 2008):
    compiler = Path(f"build/Wii_Dev_{year}/mwcceppc.exe").read_bytes()
    delta = bsdiff4.diff(stock, compiler)
    assert bsdiff4.patch(stock, delta) == compiler
    Path(f"build/wii-dev-{year}-v1.bsdiff").write_bytes(delta)
```

## Current patches

- **Struct-copy alignment.** Uses GC 3.x's operand alignment to choose copy widths while preserving
  RC1's stack layout.
- **Destroy-loop pretest.** Folds a duplicate entry guard in fixed-stride loops that call a
  function. The loop still tests for an empty range before entering the body.
- **Template vtable emission.** Emits referenced virtuals alongside out-of-line template helpers.
  Direct references can leave the vtable and its virtuals for the end of the file. The data of
  a table that is needed earlier also waits for the end of the file.
- **Deferred function exports.** Orders weak bodies using vtable slots, definition and
  reference order, and constructor cleanup order. A constructor temporary's destructor follows
  those of the members constructed before it. Keeps class-instance members together and
  preserves serialized reference order where needed under file IPA.
- **File-scope constants.** Keeps folded C++ `static const` scalars as local objects in declaration
  order, including unreferenced ones. C sources, class members, function locals and precompiled
  headers are unchanged. File IPA also keeps unreferenced constant pointers outside the small
  data sections.
- **File-IPA enum temporaries.** Emits pooled reference temporaries after the ordinary graph
  when their static inline function has no emitted body. Preserves small-data order.
- **File-IPA register order.** Adjusts virtual register assignment for inlined locals and
  arguments, propagated references, and optimizer-generated iterators when `-ipa file` is active.
- **Inlined class references.** Keeps references bound directly to caller-local class objects
  eligible for substitution through inlined floating-point selects on named scalar registers.
- **Loop-invariant member addresses.** Preserves mutable call receivers through expression
  propagation so file IPA can hoist their addresses and emit the loop entry test.
- **Aggregate-copy scheduling.** Preserves memory order within mixed scalar and array member
  copies through both scheduler passes to limit register pressure.
- **Aggregate temporaries.** Removes writes to a temporary assembled from complete members once
  the optimizer has forwarded its loads into a larger local object.
- **Scalar float returns.** Loads the nonliteral operand first for a directly returned single-precision
  addition with a literal, preserving the arithmetic operand order.
- **Paired-single stack saves.** Uses the GameCube backend's D-form cutoff for Gekko FPR saves
  and restores, matching the encoding in Echoes Wii and Corruption.

The register-order and aggregate-copy controls match all three Wii builds. The Echoes integration
sweep preserves every previous exact match, and the three rebuilt DOLs match their shipped hashes.
[Research and validation](wii-retro-compiler-research.md#native-relink-and-validation)

The relink includes recovered C implementations of register assignment and reservation, move
coalescing, graph simplification, assignment and conditional lowering, scheduler entry and dependency
construction, PCode formatting and side effects, alias analysis, inline eligibility, deferred
generation, call-graph management, IR reference packing, and template visitation.
The Windows validation runners cover function-template generation, register allocation,
precompiled headers, and Echoes object and DOL comparisons. [Test instructions](../gc2/tools/wii_retro/tests/README.md)

## Plan

1. Decompile Wii 1.0RC1 using its CodeView symbols and compare it with GC 3.0a5.2. Start with copy
   lowering, stack layout, loop handling, and scheduling. [Compiler layouts and diff map](../gc2/research/README.md)
2. Move the compatibility patches into the shared compiler sources as the relevant units are
   recovered. Build from those sources and add WebAssembly and oracle support.
3. Validate Echoes on all three Wii builds with the shared RSTL sources. Check function bodies,
   linked DOLs, and the image manifests. [Echoes integration notes](wii-retro-echoes.md)

[Compiler research notes and original patch probes](wii-retro-compiler-research.md)
