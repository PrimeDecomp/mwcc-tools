# Prime Water clipping source search

The test uses Prime USA v1.088 (`GM8E01_00`), native GC/1.3.2 and the unit's Ninja flags. Both scratch
variants use initialized `allClear` and `allIntersect` and declare `k` and `l` in their loops. The reference
variant changes `float mag = 2.f * zDiff + gkFluidMaxCrest;` to `const float& mag = ...`.
The instruction offsets, register numbers, and generated names below come from that build.

| Candidate | Saved register assignments | Two clamp arms | Instructions |
| --- | --- | --- | --- |
| Ordinary declarations | Unsatisfied. `this` r28, `mgr` r29, `computeVerts` r30, `vertPtr` and `tilesPerPatch` r31 | Satisfied | 353 |
| Reference `mag` | Satisfied. `this` r31, `mgr` r28, `computeVerts` r29, `vertPtr` and `tilesPerPatch` r30 | Unsatisfied | 352 |

The native `source_search.run` evaluated both variants and exhausted the two-candidate search. Each oracle
compile returned a whole object byte-identical to its separate native stock compile.
The [plan](examples/prime-water.py) checks the three incoming parameter moves, the `vertPtr` definition and
the `tilesPerPatch` divisor. It masks the short-lived index input of the `vertPtr` add, which is r6 in retail
and r7 in the reference candidate. The clamp check binds the address register across both arms and the joined
load. It keeps both branch displacements, r1 as the stack base, the 0x18 stack offset and the SDA21
relocation to the word for `120.f`. The two outcomes appear under `observations.candidate` and the complete
function comparison appears under `final_target_mismatch`. The checked-in function already passed these
particular windows, so the search starts from the reconstructed ordinary patch-scan control.

## First observed clamp change

Align the values by their roles. The same multiply-add of the bound difference, `2.f` and
`gkFluidMaxCrest` feeds the store and comparison in both captures. The address of the stored float and
the address of the `120.f` literal are the alternatives that feed the load of `useMag`.

| Capture boundary | Ordinary declarations | Reference `mag` |
| --- | --- | --- |
| First `ce.pass` entry (`IRO_CommonSubs`) | The stack-side arm supplies the address of the ordinary `mag` object to the join (`@2109` here). | The multiply-add is stored in `@1826`. The declaration already defines `@2109 = &@1826` ahead of the condition. The stack-side arm copies `@2109` into the join `@2111`. Copy propagation has forwarded the source alias `mag` to `@2109`. |
| `st.codegen` | Branch block 15 has both arms. Block 16 uses `LI` for the literal and branches to the join. Block 17 uses `ADDI` for the stack slot. The joined `LFS` reads GPR v76. | The same diamond remains. Block 15 forms the stack address in v77. Block 17 has `MR v76,v77` where the control has `ADDI`. The literal arm and the joined load still use v76. |
| `st.optimized` and `ra.before` | The extra stack reload for the compare disappears by `st.optimized`. `FCMPO` reads the multiply-add result directly. Both address-building arms survive. | The same reload disappears. By `ra.before`, the scheduler has moved the v77 `ADDI` earlier within block 15. The arm copy is still present. |
| Coalescing and `ra.after` | The two definitions still occupy separate arms. | The coalescer merges v77 into v76. The stack-side block loses its `MR`. The `BF` and literal-arm `B` are still recorded at `ra.after`. The surviving `ADDI`, `LI` and join load use r5. |
| Final object | `bge +12; li; b +8; addi` precedes the join. | `addi` is above the compare. `bge +8` skips the literal override and goes straight to the join. The unconditional branch disappears. |

The first IRO snapshot already shows the different placement of the address definition. The cause is bounded
by the source binding and entry to that first CSE pass. The first captured loss of the arm's work is the
coalescing merge, and the final one-branch layout is bounded by `ra.after` and the object. These captures
give both intervals without a new compiler probe.

In the reference capture, `pv.value.object` binds v77 to `@2109` and v76 to `@2111`. The instruction identity
of `MR v76,v77` at `ra.before` joins to the GPR `pv.coalesce.candidate` and a parent write
`parent=76 child=77 observed_parent=76`. The v77 node is absent from the pre-simplification instruction list
and remains in the graph with `color=76`. It is still a neighbor of `this` (v32), whose stored degree is 148
against the ordinary capture's 147. Replaying only `["degree", 32, 1]` on the ordinary capture changes seven
incorrect GPR assignments to zero. That replay tests the allocator's sensitivity to degree. A source
candidate could get the same assignments from another copy site.

## Matched-source query

`CGameCubeDoll::Update` is a 100% objdiff match and has the reversed two-arm clamp for
`rstl::min_val(1.f, (dt * 2.f) + mFader)`. The query found it at function offset `0x44`.
The source index rejected the extracted retail object because its generated relocation names differ.
For example, the `1.f` target is `@513` in the extracted object and `@817` in the private compile. Ingesting
against a separate native stock compile confirmed exact bytes and symbolic relocations. The
same query returned one hit and `source_index.verify` confirmed it in a fresh native compilation.
An explicit verified symbol correspondence would let the index accept
the extracted retail object under its exact-match gate.

In `CSamusHud::UpdateHudDynamicLights`, keep `CActorLights& lights = *mLights;` and change the next call
from `lights.SetFindShadowLight(false)` to `mLights->SetFindShadowLight(false)`. This reproduced a
786-instruction, 100% objdiff match. In the retained capture, common subexpression elimination turns the
two `mLights` reads into one load, `LWZ v69,v32,828`. The `MR v141,v69` copy is
present at allocation input. Node v141 retains its interference after coalescing into v69, and its
copy instruction is gone at `ra.after`. The index exposes coalescing records from supported captures
and can query copies of promoted scalar-array elements. A generic copy query would need a selector
joining an ordinary CSE/register copy to its allocation graph and post-allocation instruction fate.

## Reproduce

Build `mwcc-tools` and use a GC/1.3.2 [native oracle](producer.md) with its stock executable. Generate the
plans from the configured Prime checkout. These PowerShell commands make their writes under the output directory.
The generator resolves the source path from the unit's working directory. `unit.load` already supplies absolute
paths for that directory and the retail object.

```powershell
$cli = (Resolve-Path target/debug/mwcc-tools.exe).Path
$oracle = (Get-Location).Path
$work = Join-Path $oracle build/prime-water
$env:MWCC_IN_PROCESS = '0'
python docs/oracle/examples/prime-water.py --cli $cli --prime PATH_TO_PRIME --oracle-root $oracle --output $work
& $cli call source_search.run "plan=$work/water-plan.json" "output=$work/water" candidates=2 compilations=8 seconds=600
& $cli call source_search.run "plan=$work/doll-plan.json" "output=$work/doll" candidates=1 compilations=8 seconds=600
```

In each Water outcome, `artifact_directory` contains `capture.json` and `object.o`. The envelope's
`compilation.trace` contains the first two `ce.pass` snapshots for the link and the source-line
622–623 PCode in `st.codegen`, `st.optimized`, `ra.before` and `ra.after`. Inspect the corresponding
births, graph and coalescing decisions with the existing provenance method.

```powershell
$water = Get-Content "$work/water/progress.json" -Raw | ConvertFrom-Json
$link = 'SetupGridClipping__12CScriptWaterFR13CStateManageri'
foreach ($row in $water.outcomes) {
    & $cli call provenance.inspect "trace_path=$($row.artifact_directory)/capture.json" "link=$link" text=true
}
```

For the degree replay, save `compilation.trace` as `ordinary.trace` beside `ordinary.o` and load that
prefix in a `trace.load` session with version `GC_1_3_2` and `target_asm` pointing to Prime's extracted
`build/GM8E01_00/asm/MetroidPrime/ScriptObjects/CScriptWater.s`. Run
`trace.replay` with the Water link and `edits=[["degree",32,1]]`.

Use the Doll outcome to fill the [index ingest spec](source-index.md#ingest-format-1). Set `capture`
and `object` to its retained artifacts and `snapshot` to null. Set both source fields to the
envelope's `inputs.source`, and use the exact `inputs.working_directory`, `inputs.flags` and
`inputs.trace_options` in the build. Declare `Update__13CGameCubeDollFf` at lines 60–65 of
`CGameCubeDoll.cpp`. Compile the retained source separately with the stock compiler and those flags
to obtain the exact reference object for `target`. Then run the generated query.
Keep the same shell environment from capture through verification so that the environment digest agrees.

```powershell
& $cli call source_index.ingest "spec=$work/doll-ingest.json" "index=$work/index"
& $cli call source_index.query "query=$work/doll-query.json" "index=$work/index"
& $cli call source_index.verify "query=$work/doll-query.json" "index=$work/index" id=ENTRY_ID "output=$work/verified" seconds=240
```

## Research notes

The original December 1 notes provide additional history for the two experiments.

- [Water clipping](https://collab.decomp.dev/projects/prime/docs/research/CScriptWater-phantom-20261201.md)
- [Hud dynamic lights](https://collab.decomp.dev/projects/prime/docs/research/CSamusHud-UpdateHudDynamicLights-graph-20261201.md)
