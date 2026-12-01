# What-if instructions: `MWCC_ORACLE_INJECT` (prototype)

Part of the [oracle documentation](../oracle.md).

Edits one function's PCode inside GC/2.7, then lets the rest of the compiler run. Use it when the residual is a
register assignment and no source variant moves it: instead of guessing source, ask which added copy or moved
instruction gives the target's code. Then look for source that makes that edit.

```sh
MWCC_ORACLE_INJECT="Think__7CEntityFfR13CStateManager raw list" mwcc-tools run mwcceppc.exe ... -c a.cpp -o a.o
MWCC_ORACLE_INJECT="Think__7CEntityFfR13CStateManager raw copy 1200 r33" mwcc-tools run mwcceppc.exe ... -c a.cpp -o a.o
```

The value is `FUNCTION STAGE EDIT; EDIT...`. `FUNCTION` is the link name. `STAGE` is:

| Stage | When |
| --- | --- |
| `raw` | Before the global optimizer. A copy it can fold disappears, as one made by source would. |
| `presched` | Before the first scheduling. |
| `precolor` | Before the register allocation. |

Edits number instructions as `list` prints them at that stage, before any edit:

| Edit | Effect |
| --- | --- |
| `list` | Prints `inject.i INDEX block=B op=OP args=... flags=F` for each instruction. |
| `copy N rR [before M]` | N reads rR through a new register, copied just before N (or M). |
| `dest N [before M]` | N writes its GPR through a new register, copied just after N (or before M). |
| `move N before M` | Moves N. |
| `pass N rR\|fR S` | The call N also takes the argument register R, copied from S (-1: as it is). |

Edits stay within a block. An edit that does not apply prints `inject.error` and changes nothing, so a sweep must
check for it.

## Reading a sweep

Compile once per edit and compare the function with the target's, ignoring relocated fields.

* Prefer `raw`. An exact edit at `precolor` or `presched` can be one that no source makes, because the optimizer folds it.
* Several edits may be exact, since the allocator sees only the resulting graph. A hit says a copy there is
  sufficient. It does not say the original source had it.
* A hit on a string address is one a plain local makes: expression propagation never forwards string constants.

In Echoes' `CSporbBase::UpdateGrabber` (1,741 instructions) a sweep found 50 exact single copies, one of them the
address of a string argument. `const char* effect = "telegraph";` is that copy, and made the function exact.

## Limits

WebAssembly GC/2.7 module with `ORACLE_PROBES` only. Build it with `ninja build/GC_2_7/wasm/linked/mwcc.wasm`. There is no
`mwcc-tools` method or test for it yet.
