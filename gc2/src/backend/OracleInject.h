// What-if instructions (MWCC_ORACLE_INJECT; WebAssembly oracle only): edits one function's PCode at a
// stage, then lets the rest of the compiler run. See docs/oracle/inject.md.
//
// MWCC_ORACLE_INJECT is `FUNCTION STAGE EDIT; EDIT...`: FUNCTION's link name, STAGE `raw` (before the
// global optimizer), `presched` (before the first scheduling) or `precolor` (before the allocation).
// Instructions are numbered at STAGE, before any edit, as the edit `list` prints them. An edit that does
// not apply prints `inject.error` and changes nothing.
#include <stdarg.h>
#include <stdlib.h>

enum { INJECT_MAX = 200000 };
static PCode* inject_table[INJECT_MAX];
static int inject_count;

static int inject_is_gpr(PCodeArg* op, int effect) {
    return op->kind == PCOp_REGISTER && op->arg == RegClass_GPR &&
           (op->data.reg.effect & effect);
}

static void inject_fail(const char* format, ...) {
    va_list list;
    char buf[300];

    va_start(list, format);
    vsnprintf(buf, sizeof(buf), format, list);
    va_end(list);
    printf("inject.error %s\n", buf);
}

static PCode* inject_get(int index) {
    if (index < 0 || index >= inject_count || !inject_table[index]) {
        inject_fail("no instruction %d", index);
        return NULL;
    }
    return inject_table[index];
}

static void inject_unlink(PCode* pcode) {
    if (pcode->prevPCode) {
        pcode->prevPCode->nextPCode = pcode->nextPCode;
    } else {
        pcode->block->firstPCode = pcode->nextPCode;
    }
    if (pcode->nextPCode) {
        pcode->nextPCode->prevPCode = pcode->prevPCode;
    } else {
        pcode->block->lastPCode = pcode->prevPCode;
    }
    pcode->block->pcodeCount--;
    pcode->block->flags &= ~fScheduled;
}

static PCode* inject_move(RegClass rclass, int dest, int src) {
    return makepcode(rclass == RegClass_FPR ? PC_FMR : PC_MR, dest, src);
}

// An edit may not cross blocks.
static int inject_same_block(PCode* a, PCode* b) {
    if (a->block == b->block) {
        return TRUE;
    }
    inject_fail("instructions in different blocks");
    return FALSE;
}

static void inject_list(void) {
    PCodeBlock* block;
    PCode* pcode;
    PCodeArg* op;
    int index = 0;
    int i;

    for (block = pcbasicblocks; block; block = block->nextBlock) {
        for (pcode = block->firstPCode; pcode; pcode = pcode->nextPCode, index++) {
            printf(
                "inject.i %d block=%d op=%s args=",
                index,
                block->blockIndex,
                opcodeinfo[pcode->op].name
            );
            for (i = 0; i < pcode->argCount; i++) {
                op = &pcode->args[i];
                if (op->kind == PCOp_REGISTER &&
                    (op->arg == RegClass_GPR || op->arg == RegClass_FPR)) {
                    printf(
                        "%s%c%d%s%s",
                        i ? "," : "",
                        op->arg == RegClass_GPR ? 'r' : 'f',
                        op->data.reg.reg,
                        op->data.reg.effect & EffectRead ? "R" : "",
                        op->data.reg.effect & EffectWrite ? "W" : ""
                    );
                } else if (op->kind == PCOp_IMMEDIATE) {
                    printf("%s#%d", i ? "," : "", (int)op->data.imm.value);
                } else if (op->kind == PCOp_MEMORY && op->data.mem.obj) {
                    printf(
                        "%s%s+%d",
                        i ? "," : "",
                        op->data.mem.obj->name ? op->data.mem.obj->name->name : "?",
                        (int)op->data.mem.offset
                    );
                } else {
                    printf("%s-", i ? "," : "");
                }
            }
            printf(" flags=%x\n", (unsigned)pcode->flags);
        }
    }
}

// copy N R [before M]: N reads the GPR R through a new register, copied from R just before N (or M).
static void inject_copy(int a, int reg, int b) {
    PCode* at = inject_get(a);
    PCode* where = b >= 0 ? inject_get(b) : at;
    PCodeArg* op;
    int copy = -1;
    int i;

    if (!at || !where || !inject_same_block(at, where)) {
        return;
    }
    for (i = 0; i < at->argCount; i++) {
        op = &at->args[i];
        if (inject_is_gpr(op, EffectRead) && op->data.reg.reg == reg) {
            if (op->data.reg.effect & EffectWrite) {
                inject_fail("%d writes r%d too", a, reg);
                return;
            }
            if (copy < 0) {
                copy = used_virtual_registers[RegClass_GPR]++;
            }
            op->data.reg.reg = copy;
        }
    }
    if (copy < 0) {
        inject_fail("%d does not read r%d", a, reg);
        return;
    }
    insertpcodebefore(where, inject_move(RegClass_GPR, copy, reg));
}

// dest N [before M]: N writes its GPR (its first operand) through a new register, copied just after N
// (or before M).
static void inject_dest(int a, int b) {
    PCode* at = inject_get(a);
    PCode* where = b >= 0 ? inject_get(b) : NULL;
    PCode* move;
    PCodeArg* op;
    int reg;

    if (!at || (b >= 0 && (!where || !inject_same_block(at, where)))) {
        return;
    }
    op = &at->args[0];
    if (at->argCount < 1 || !inject_is_gpr(op, EffectWrite) ||
        (op->data.reg.effect & EffectRead)) {
        inject_fail("%d does not write a GPR", a);
        return;
    }
    reg = op->data.reg.reg;
    op->data.reg.reg = used_virtual_registers[RegClass_GPR]++;
    move = inject_move(RegClass_GPR, reg, op->data.reg.reg);
    if (where) {
        insertpcodebefore(where, move);
    } else {
        insertpcodeafter(at, move);
    }
}

// pass N R S: the call N also takes the argument register R (a GPR r or an FPR f), copied from S just
// before N, or as it is where S is -1.
static void inject_pass(int a, RegClass rclass, int reg, int src) {
    PCode* at = inject_get(a);
    PCode* call;
    PCodeArg* op = NULL;
    size_t size;
    int i;

    if (!at) {
        return;
    }
    if (!(at->flags & fIsCall)) {
        inject_fail("%d is not a call", a);
        return;
    }
    size = offsetof(PCode, args) + sizeof(PCodeArg) * at->argCount;
    call = lalloc(size + sizeof(PCodeArg));
    memclrw(call, size + sizeof(PCodeArg));
    memcpy(call, at, size);
    for (i = 0; i < call->argCount; i++) {
        op = &call->args[i];
        if (op->kind == PCOp_REGISTER && op->arg == rclass && op->data.reg.reg == reg) {
            break;
        }
    }
    if (i == call->argCount) {
        op = &call->args[call->argCount++];
        op->kind = PCOp_REGISTER;
        op->arg = rclass;
        op->data.reg.reg = reg;
        op->data.reg.effect = 0;
    }
    op->data.reg.effect |= EffectRead;
    insertpcodebefore(at, call);
    inject_unlink(at);
    inject_table[a] = call;
    if (src >= 0) {
        insertpcodebefore(call, inject_move(rclass, reg, src));
    }
}

static void inject_edit(const char* edit) {
    PCode* at;
    PCode* where;
    int a;
    int b;
    int reg;
    int src;
    char c;

    while (*edit == ' ') {
        edit++;
    }
    if (!*edit) {
        return;
    }
    if (!strcmp(edit, "list")) {
        inject_list();
        return;
    }
    if (sscanf(edit, "copy %d r%d before %d", &a, &reg, &b) == 3) {
        inject_copy(a, reg, b);
    } else if (sscanf(edit, "copy %d r%d", &a, &reg) == 2) {
        inject_copy(a, reg, -1);
    } else if (sscanf(edit, "dest %d before %d", &a, &b) == 2) {
        inject_dest(a, b);
    } else if (sscanf(edit, "dest %d", &a) == 1) {
        inject_dest(a, -1);
    } else if (sscanf(edit, "pass %d %c%d %d", &a, &c, &reg, &src) == 4) {
        inject_pass(a, c == 'f' ? RegClass_FPR : RegClass_GPR, reg, src);
    } else if (sscanf(edit, "move %d before %d", &a, &b) == 2) {
        at = inject_get(a);
        where = inject_get(b);
        if (at && where && at != where && inject_same_block(at, where)) {
            inject_unlink(at);
            insertpcodebefore(where, at);
        }
    } else {
        inject_fail("bad edit: %s", edit);
    }
}

static void oracle_inject(Object* func, const char* stage) {
    const char* spec = getenv("MWCC_ORACLE_INJECT");
    const char* name;
    size_t length;
    char edit[200];
    PCodeBlock* block;
    PCode* pcode;

    if (!spec || !*spec) {
        return;
    }
    name = CMangler_GetLinkName(func)->name;
    length = strlen(name);
    if (strncmp(spec, name, length) || spec[length] != ' ') {
        return;
    }
    spec += length + 1;
    length = strlen(stage);
    if (strncmp(spec, stage, length) || spec[length] != ' ') {
        return;
    }
    spec += length + 1;

    inject_count = 0;
    for (block = pcbasicblocks; block; block = block->nextBlock) {
        for (pcode = block->firstPCode; pcode; pcode = pcode->nextPCode) {
            if (inject_count < INJECT_MAX) {
                inject_table[inject_count++] = pcode;
            }
        }
    }
    while (*spec) {
        for (length = 0; *spec && *spec != ';'; spec++) {
            if (length + 1 < sizeof(edit)) {
                edit[length++] = *spec;
            }
        }
        edit[length] = 0;
        inject_edit(edit);
        if (*spec == ';') {
            spec++;
        }
    }
}
