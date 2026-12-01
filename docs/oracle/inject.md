# What-if instructions

Part of the [oracle documentation](../oracle.md).

Edits one function's PCode inside the compiler, then lets the rest of it run. Use it when the residual is a
register assignment and no source variant moves it: instead of guessing source, ask which added copy or moved
instruction gives the target's code. Then look for source that makes that edit.

```sh
mwcc-tools run --inject "Think__7CEntityFfR13CStateManager raw list" mwcceppc.exe ... -c a.cpp -o a.o
mwcc-tools run --inject "Think__7CEntityFfR13CStateManager raw copy 1200 r33" mwcceppc.exe ... -c a.cpp -o a.o
```

To try many edits against a target, use the `inject` space of an experiment
([experiments](experiments.md#pcode-edits)): it checks each compile's console as below, and scores it.

The edits are `FUNCTION STAGE EDIT; EDIT...`. `FUNCTION` is the link name. `STAGE` is:

| Stage | When |
| --- | --- |
| `raw` | Before the global optimizer. A copy it can fold disappears, as one made by source would. |
| `presched` | Before the first scheduling (only with the scheduling on). |
| `precolor` | Before the register allocation. |

Edits number instructions as `list` prints them at that stage, before any edit:

| Edit | Effect |
| --- | --- |
| `list` | Prints `inject.i INDEX block=B op=OP args=... flags=F` for each instruction. |
| `copy N rR [before M]` | N reads rR through a new register, copied just before N (or M). Nothing between M and N may write rR. |
| `dest N [before M]` | N writes its GPR through a new register, copied just after N (or before M). Nothing between N and M may use the GPR. |
| `move N before M` | Moves N, past instructions it does not depend on. |
| `pass N rR\|fR S` | The call N also takes the argument register R (r3 to r10, f1 to f8), copied from S (-1: as it is). |

Edits stay within a block. `move` takes two memory accesses, one of them a write, to depend on each other, since what
they alias is not known at every stage. It does not move a branch or a call.

The compile prints to its standard output:

* `inject.applied FUNCTION STAGE: EDIT` for each edit made. The optimizer or the allocator may still undo it, so the
  object may be as without it.
* `inject.error REASON` for an edit that does not apply, which changes nothing, a stage that does not exist, and a
  function that does not reach the stage.

`run --inject` fails when the compile does not print `inject.applied` for each edit, or prints `inject.error`. The
object is written all the same.

## Reading a sweep

Compile once per edit and compare the function with the target's, ignoring relocated fields.

* A sweep of an experiment (`"sweep": ["copy", "dest"]`) makes the edits from the function's `list`: `copy N rR` for
  each GPR but r1, r2 and r13 an instruction (not a branch or a call) reads and does not write, and `dest N` for
  each instruction (not a call) whose first operand is a GPR it only writes. Its rows say `unchanged` for an edit that left the
  object as the control's, and `object_sha1` is the same for edits the compiler made equal.
* Prefer `raw`. An exact edit at `precolor` or `presched` can be one that no source makes, because the optimizer folds it.
* Several edits may be exact, since the allocator sees only the resulting graph. A hit says a copy there is
  sufficient. It does not say the original source had it.
* A hit on a string address is one a plain local makes: expression propagation never forwards string constants.

In Echoes' `CSporbBase::UpdateGrabber` (1,741 instructions) a `dest` sweep at `raw` found 50 exact edits of 856, two
of them the addresses of string arguments, and a `copy` one found none. `const char* effect = "telegraph";` is one of the two, and made the function exact.

## Limits

The GC 2.7, 2.6 and 1.3.2 modules have it (`wasm/src/pcode_edit.c`). Build one with
`ninja build/GC_2_7/wasm/mwcc.wasm` ([BUILDING.md](../../BUILDING.md#the-webassembly-modules)).

The edits need a compiler that runs in process. They cannot be combined with a trace.

The module reads them from `MWCC_ORACLE_INJECT`, which only `run --inject` and an experiment's candidates set. One in
the caller's environment is dropped: `mwcc-tools run` says so, and `run ninja` and the methods that compile a unit
ignore it, so one left exported does not change an object.
