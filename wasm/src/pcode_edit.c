/* What-if PCode edits (MWCC_ORACLE_INJECT; docs/oracle/inject.md): edits one function's PCode at a stage, then lets the
 * rest of the compiler run. The GC modules with the oracle's probes have it (include/compiler/OracleProbes.h's
 * ORACLE_EDIT); every other build of this source is empty.
 *
 * Instructions are numbered at the stage, before any edit. An edit is checked before it changes anything: it prints
 * `inject.applied`, or `inject.error` and changes nothing. */
#include "version.h"

#if defined(ORACLE_PROBES) && VERSION != VERSION_WII_1_0RC1
#include "compiler/OracleProbes.h"
#include "compiler/CMangler.h"
#include "compiler/CParser.h"
#include "compiler/CompilerTools.h"
#include "compiler/PCode.h"
#include "compiler/PCodeInfo.h"
#include "compiler/RegisterInfo.h"
#include "compiler/Registers.h"
#include "compiler/objects.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static PCode** table;
static int count;
static int reached;
static int reported;

static int fail(const char* reason, int index)
{
    printf("inject.error %s (instruction %d)\n", reason, index);
    return 0;
}

/* --- the instructions */

static PCode* instruction(int index)
{
    if (index < 0 || index >= count) {
        fail("no such instruction", index);
        return NULL;
    }
    return table[index];
}

static int is_register(const PCodeArg* arg, int rclass, int reg, int effect)
{
    return arg->kind == PCOp_REGISTER && arg->arg == rclass && arg->data.reg.reg == reg &&
        (arg->data.reg.effect & effect);
}

static int uses(const PCode* pcode, int rclass, int reg, int effect)
{
    int i;

    for (i = 0; i < pcode->argCount; i++) {
        if (is_register(&pcode->args[i], rclass, reg, effect)) {
            return 1;
        }
    }
    return 0;
}

/* Whether A is before B in their block, or is B. */
static int precedes(const PCode* a, const PCode* b)
{
    for (; a; a = a->nextPCode) {
        if (a == b) {
            return 1;
        }
    }
    return 0;
}

/* Whether the instructions from FIRST to LAST (not included) have REG with EFFECT. */
static int used_between(const PCode* first, const PCode* last, int rclass, int reg, int effect)
{
    for (; first != last; first = first->nextPCode) {
        if (uses(first, rclass, reg, effect)) {
            return 1;
        }
    }
    return 0;
}

/* Whether A and B may not trade places. (Two memory accesses, one of them a write, may not: what they alias is not
 * known at every stage.) */
static int conflict(const PCode* a, const PCode* b)
{
    int i;

    if ((a->flags | b->flags) & (fIsBranch | fIsCall | fSideEffects)) {
        return 1;
    }
    if ((a->flags & (fIsRead | fIsWrite)) && (b->flags & (fIsRead | fIsWrite)) &&
        ((a->flags | b->flags) & (fIsWrite | fIsVolatile))) {
        return 1;
    }
    for (i = 0; i < a->argCount; i++) {
        const PCodeArg* arg = &a->args[i];
        if (arg->kind == PCOp_REGISTER &&
            uses(
                b,
                arg->arg,
                arg->data.reg.reg,
                arg->data.reg.effect & EffectWrite ? EffectRead | EffectWrite : EffectWrite
            )) {
            return 1;
        }
    }
    return 0;
}

static PCode* make_move(int rclass, int dest, int src)
{
    return makepcode(rclass == RegClass_FPR ? PC_FMR : PC_MR, dest, src);
}

/* --- the edits: each returns whether it applied */

static int edit_list(void)
{
    PCode* pcode;
    const PCodeArg* arg;
    int index;
    int i;

    for (index = 0; index < count; index++) {
        pcode = table[index];
        printf(
            "inject.i %d block=%d op=%s args=",
            index,
            pcode->block->blockIndex,
            opcodeinfo[pcode->op].name
        );
        for (i = 0; i < pcode->argCount; i++) {
            arg = &pcode->args[i];
            printf("%s", i ? "," : "");
            if (arg->kind == PCOp_REGISTER && (arg->arg == RegClass_GPR || arg->arg == RegClass_FPR)) {
                printf(
                    "%c%d%s%s",
                    arg->arg == RegClass_GPR ? 'r' : 'f',
                    arg->data.reg.reg,
                    arg->data.reg.effect & EffectRead ? "R" : "",
                    arg->data.reg.effect & EffectWrite ? "W" : ""
                );
            } else if (arg->kind == PCOp_IMMEDIATE) {
                printf("#%d", (int)arg->data.imm.value);
            } else if (arg->kind == PCOp_MEMORY && arg->data.mem.obj) {
                printf(
                    "%s+%d",
                    arg->data.mem.obj->name ? arg->data.mem.obj->name->name : "?",
                    (int)arg->data.mem.offset
                );
            } else {
                printf("-");
            }
        }
        printf(" flags=%x\n", (unsigned)pcode->flags);
    }
    return 1;
}

/* N reads the GPR REG through a new register, copied just before N (or BEFORE). */
static int edit_copy(int n, int reg, int before)
{
    PCode* at = instruction(n);
    PCode* where = before >= 0 ? instruction(before) : at;
    int copy;
    int i;

    if (!at || !where) {
        return 0;
    }
    if (!uses(at, RegClass_GPR, reg, EffectRead)) {
        return fail("it does not read the register", n);
    }
    if (uses(at, RegClass_GPR, reg, EffectWrite)) {
        return fail("it writes the register too", n);
    }
    if (!precedes(where, at)) {
        return fail("the copy would not be before it, in its block", n);
    }
    if (used_between(where, at, RegClass_GPR, reg, EffectWrite)) {
        return fail("the register is written between the copy and it", n);
    }
    copy = used_virtual_registers[RegClass_GPR]++;
    for (i = 0; i < at->argCount; i++) {
        if (is_register(&at->args[i], RegClass_GPR, reg, EffectRead)) {
            at->args[i].data.reg.reg = copy;
        }
    }
    insertpcodebefore(where, make_move(RegClass_GPR, copy, reg));
    return 1;
}

/* N writes its GPR (its first operand) through a new register, copied just after N (or before BEFORE). */
static int edit_dest(int n, int before)
{
    PCode* at = instruction(n);
    PCode* where = before >= 0 ? instruction(before) : NULL;
    PCode* move;
    int reg;
    int i;

    if (!at || (before >= 0 && !where)) {
        return 0;
    }
    if (at->argCount < 1 || (at->flags & (fIsBranch | fIsCall)) || at->args[0].kind != PCOp_REGISTER ||
        at->args[0].arg != RegClass_GPR ||
        (at->args[0].data.reg.effect & (EffectRead | EffectWrite)) != EffectWrite) {
        return fail("it does not write a GPR", n);
    }
    reg = at->args[0].data.reg.reg;
    for (i = 1; i < at->argCount; i++) {
        if (is_register(&at->args[i], RegClass_GPR, reg, EffectWrite)) {
            return fail("it writes the register twice", n);
        }
    }
    if (where) {
        if (where == at || !precedes(at, where)) {
            return fail("the copy would not be after it, in its block", n);
        }
        if (used_between(at->nextPCode, where, RegClass_GPR, reg, EffectRead | EffectWrite)) {
            return fail("the register is used between it and the copy", n);
        }
    }
    at->args[0].data.reg.reg = used_virtual_registers[RegClass_GPR]++;
    move = make_move(RegClass_GPR, reg, at->args[0].data.reg.reg);
    if (where) {
        insertpcodebefore(where, move);
    } else {
        insertpcodeafter(at, move);
    }
    return 1;
}

/* N is moved before BEFORE, past instructions that do not depend on it. */
static int edit_move(int n, int before)
{
    PCode* at = instruction(n);
    PCode* where = instruction(before);
    PCode* first;
    PCode* last;
    SInt32 sourceoffset;

    if (!at || !where) {
        return 0;
    }
    if (at->flags & (fIsBranch | fIsCall)) {
        return fail("a branch or call cannot move", n);
    }
    if (precedes(where, at)) {
        first = where;
        last = at;
    } else if (precedes(at, where)) {
        first = at->nextPCode;
        last = where;
    } else {
        return fail("it would leave its block", n);
    }
    if (first == last) {
        return fail("it is there already", n);
    }
    for (; first != last; first = first->nextPCode) {
        if (conflict(at, first)) {
            return fail("it depends on an instruction it would pass", n);
        }
    }
    if (at->prevPCode) {
        at->prevPCode->nextPCode = at->nextPCode;
    } else {
        at->block->firstPCode = at->nextPCode;
    }
    if (at->nextPCode) {
        at->nextPCode->prevPCode = at->prevPCode;
    } else {
        at->block->lastPCode = at->prevPCode;
    }
    at->block->pcodeCount--;
    sourceoffset = at->sourceoffset;
    insertpcodebefore(where, at);
    at->sourceoffset = sourceoffset;
    return 1;
}

/* The call N also takes the argument register REG, copied from SRC just before N, or as it is (SRC -1). */
static int edit_pass(int n, int rclass, int reg, int src)
{
    PCode* at = instruction(n);
    int i;

    if (!at) {
        return 0;
    }
    if (!(at->flags & fIsCall)) {
        return fail("it is not a call", n);
    }
    if (rclass == RegClass_GPR ? reg < 3 || reg > 10 : reg < 1 || reg > 8) {
        return fail("not an argument register", n);
    }
    if (src < -1 || src >= used_virtual_registers[rclass]) {
        return fail("no such register to copy from", n);
    }
    if (uses(at, rclass, reg, EffectRead)) {
        return fail("it takes the register already", n);
    }
    for (i = 0; i < at->argCount; i++) {
        if (is_register(&at->args[i], rclass, reg, EffectWrite)) {
            at->args[i].data.reg.effect |= EffectRead;
            if (src >= 0) {
                insertpcodebefore(at, make_move(rclass, reg, src));
            }
            return 1;
        }
    }
    /* (a call's operands include every register it may change, so every argument register) */
    return fail("its operands do not have the register", n);
}

/* --- the specification */

/* Whether EDIT is all FORMAT, with CONVERSIONS (the module's sscanf has only integers and %n). */
#define SCAN(conversions, format, ...) \
    (end = -1, sscanf(edit, format "%n", __VA_ARGS__, &end) == (conversions) && end >= 0 && !edit[end])

static int apply(char* edit)
{
    char* name;
    char file;
    int n;
    int reg;
    int other;
    int end;

    if (!strcmp(edit, "list")) {
        return edit_list();
    }
    if (SCAN(3, "copy %d r%d before %d", &n, &reg, &other) && other >= 0) {
        return edit_copy(n, reg, other);
    }
    if (SCAN(2, "copy %d r%d", &n, &reg)) {
        return edit_copy(n, reg, -1);
    }
    if (SCAN(2, "dest %d before %d", &n, &other) && other >= 0) {
        return edit_dest(n, other);
    }
    if (SCAN(1, "dest %d", &n)) {
        return edit_dest(n, -1);
    }
    if (SCAN(2, "move %d before %d", &n, &other)) {
        return edit_move(n, other);
    }
    /* (the register's letter is read here: r a GPR, f an FPR) */
    if (!strncmp(edit, "pass ", 5)) {
        for (name = edit + 5; *name && *name != 'r' && *name != 'f'; name++) {
        }
        file = *name;
        if (file) {
            int parsed;
            *name = 'r';
            parsed = SCAN(3, "pass %d r%d %d", &n, &reg, &other);
            *name = file;
            if (parsed) {
                return edit_pass(n, file == 'f' ? RegClass_FPR : RegClass_GPR, reg, other);
            }
        }
    }
    printf("inject.error not an edit: %s\n", edit);
    return 0;
}

/* SPEC's next word, its length in LENGTH. */
static const char* word(const char** spec, int* length)
{
    const char* start = *spec;

    while (*start == ' ') {
        start++;
    }
    for (*length = 0; start[*length] && start[*length] != ' '; ++*length) {
    }
    *spec = start + *length;
    return start;
}

static int is_word(const char* start, int length, const char* name)
{
    return (int)strlen(name) == length && !strncmp(start, name, length);
}

static void report_unreached(void)
{
    if (!reached) {
        printf("inject.error the function did not reach the stage: %s\n", getenv("MWCC_ORACLE_INJECT"));
    }
}

void OracleEdit(void* function, const char* stage)
{
    const char* spec = getenv("MWCC_ORACLE_INJECT");
    const char* name;
    const char* at;
    const char* link;
    char* edit;
    int name_length;
    int length;
    PCodeBlock* block;
    PCode* pcode;

    if (!spec || !*spec) {
        return;
    }
    name = word(&spec, &name_length);
    at = word(&spec, &length);
    if (!reported) {
        reported = 1;
        if (!is_word(at, length, "raw") && !is_word(at, length, "presched") && !is_word(at, length, "precolor")) {
            printf("inject.error not a stage: %.*s\n", length, at);
            reached = 1;
        }
        atexit(report_unreached);
    }
    link = CMangler_GetLinkName((Object*)function)->name;
    if (!is_word(name, name_length, link) || !is_word(at, length, stage)) {
        return;
    }
    reached = 1;

    count = 0;
    for (block = pcbasicblocks; block; block = block->nextBlock) {
        for (pcode = block->firstPCode; pcode; pcode = pcode->nextPCode) {
            count++;
        }
    }
    table = lalloc((count + 1) * sizeof(PCode*));
    count = 0;
    for (block = pcbasicblocks; block; block = block->nextBlock) {
        for (pcode = block->firstPCode; pcode; pcode = pcode->nextPCode) {
            table[count++] = pcode;
        }
    }
    for (;;) {
        while (*spec == ' ' || *spec == ';') {
            spec++;
        }
        if (!*spec) {
            break;
        }
        for (length = 0; spec[length] && spec[length] != ';'; length++) {
        }
        edit = lalloc(length + 1);
        memcpy(edit, spec, length);
        spec += length;
        while (edit[length - 1] == ' ') {
            length--;
        }
        edit[length] = 0;
        if (apply(edit)) {
            printf("inject.applied %s %s: %s\n", link, stage, edit);
        }
    }
}
#endif
