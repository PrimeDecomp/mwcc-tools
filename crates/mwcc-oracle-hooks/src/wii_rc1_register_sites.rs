//! Verified counter writes in the Wii 1.0RC1 executable.

/// The writes to used_virtual_registers and the two CodeGen_Generator scope boundaries.
pub const STRUCTURAL: [u32; 6] = [
    0x5b127d, // close_temp_registers
    0x5b1337, // check_temp_registers
    0x5b17d0, // init_registers
    0x5b3f6f, // colorinstructions
    0x46a55a, // assignment to gFunction
    0x46b3c1, // normal CodeGen_Generator epilogue
];

pub const CALL_RESULT_UNIT: &str = "src/optimizer/FunctionCalls.c";

// Source line, register class, origin binding, native write, and alternate
// native write for an aggregate returned in GPRs.
pub const CALL_RESULT_WRITES: &[(u16, u8, u8, u32, Option<u32>)] = &[
    (788, 3, 2, 0x5fcd3e, None),
    (792, 2, 2, 0x5fcd80, None),
    (796, 3, 2, 0x5fcd3e, None), // RC1 shares the FPR allocation with scalar floats.
    (805, 4, 2, 0x5fcebd, None),
    (812, 4, 3, 0x5fce22, Some(0x5fd2a2)),
    (813, 4, 4, 0x5fce37, Some(0x5fd2b7)),
    (818, 4, 2, 0x5fd244, Some(0x5fd314)),
];

// The source unit, line, inlined call's line (or zero), native counter write,
// register class (u8::MAX for an indexed write), and the descriptor's object, operand and origin bindings.
type Write = (&'static str, u16, u16, u32, u8, [u8; 3]);
#[rustfmt::skip]
pub const WRITES: &[Write] = &[
    ("src/backend/InstrSelection.c", 3368, 0, 0x52078d, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 3389, 0, 0x52056a, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 3410, 0, 0x5204b6, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 3537, 1309, 0x52749b, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 3664, 0, 0x51fb16, 3, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 3664, 434, 0x5299fa, 3, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 3715, 0, 0x51fa66, 3, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 3874, 0, 0x51f2cc, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 5892, 0, 0x51b0a0, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 6084, 0, 0x51a776, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 6085, 0, 0x51a783, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 6127, 0, 0x51ac4b, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 6131, 0, 0x51ac78, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 6150, 0, 0x51acfe, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 6160, 0, 0x51ad4b, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 7705, 0, 0x51626e, 3, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 7799, 0, 0x51608c, 4, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 7812, 0, 0x51603e, 2, [0, 0, 0]),
    ("src/backend/InstrSelection.c", 7825, 0, 0x515f2f, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 53, 0, 0x5afe8a, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 69, 0, 0x5afbba, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 92, 0, 0x5afc4c, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 111, 0, 0x5afd07, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 130, 0, 0x5afdc7, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 196, 0, 0x5af8bb, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 235, 0, 0x5af4c9, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 255, 0, 0x5af543, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 569, 0, 0x5ae927, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 593, 0, 0x5ae987, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 626, 0, 0x5aea65, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 627, 0, 0x5aea81, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 645, 0, 0x5aea3a, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 692, 0, 0x5ae7d5, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 696, 0, 0x5ae7e9, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 700, 0, 0x5ae7fd, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 707, 0, 0x5ae5e7, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 716, 0, 0x5ae82d, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 743, 0, 0x5ae846, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 772, 0, 0x5ae859, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 840, 0, 0x5adeb9, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 843, 0, 0x5aded9, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 885, 0, 0x5ae348, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 892, 0, 0x5adffd, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 899, 0, 0x5ae376, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 907, 0, 0x5ae3a6, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 908, 0, 0x5ae3b8, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 933, 0, 0x5ae12e, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 935, 0, 0x5ae44c, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 936, 0, 0x5ae466, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 978, 0, 0x5adde6, 3, [0, 0, 0]),
    ("src/backend/Operands.c", 989, 0, 0x5addf9, 3, [0, 0, 0]),
    ("src/backend/Operands.c", 1016, 0, 0x5adcd6, 2, [0, 0, 0]),
    ("src/backend/Operands.c", 1021, 0, 0x5adcea, 2, [0, 0, 0]),
    ("src/backend/Operands.c", 1027, 0, 0x5adcfd, 2, [0, 0, 0]),
    ("src/backend/Operands.c", 1158, 0, 0x5ad79c, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1261, 0, 0x5ad3d6, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1265, 0, 0x5ad3e6, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1281, 0, 0x5ad495, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1288, 0, 0x5ad4ad, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1313, 0, 0x5ad276, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1315, 0, 0x5ad28a, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1378, 0, 0x5ad063, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1384, 0, 0x5ad0ef, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1415, 0, 0x5ace66, 3, [0, 0, 0]),
    ("src/backend/Operands.c", 1417, 0, 0x5ace7c, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1425, 0, 0x5acf4f, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1432, 0, 0x5aceda, 3, [0, 0, 0]),
    ("src/backend/Operands.c", 1435, 0, 0x5acf96, 3, [0, 0, 0]),
    ("src/backend/Operands.c", 1467, 0, 0x5acca6, 3, [0, 0, 0]),
    ("src/backend/Operands.c", 1475, 0, 0x5acd6d, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1482, 0, 0x5accf9, 3, [0, 0, 0]),
    ("src/backend/Operands.c", 1485, 0, 0x5acdb6, 3, [0, 0, 0]),
    ("src/backend/Operands.c", 1505, 0, 0x5acb87, 3, [0, 0, 0]),
    ("src/backend/Operands.c", 1509, 0, 0x5acbfb, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1526, 0, 0x5acb0c, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1755, 0, 0x5aff0e, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1756, 0, 0x5aff1e, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1761, 0, 0x5aff4c, 4, [0, 0, 0]),
    ("src/backend/Operands.c", 1768, 0, 0x5affb9, 4, [0, 0, 0]),
    ("src/backend/PCodeUtilities.c", 324, 0, 0x5b281c, 4, [0, 0, 0]),
    ("src/backend/RegisterInfo.c", 411, 0, 0x5909d7, 4, [2, 0, 0]),
    ("src/backend/RegisterInfo.c", 412, 0, 0x5909e4, 4, [3, 0, 0]),
    ("src/backend/Registers.c", 73, 0, 0x5b16fa, u8::MAX, [1, 0, 0]),
    ("src/backend/SFPE_PPC_EABI.c", 26, 971, 0x592187, 4, [0, 0, 0]),
    ("src/backend/SFPE_PPC_EABI.c", 172, 0, 0x59362a, 4, [0, 0, 0]),
    ("src/backend/SFPE_PPC_EABI.c", 173, 0, 0x59363b, 4, [0, 0, 0]),
    ("src/backend/SFPE_PPC_EABI.c", 1008, 0, 0x592d32, 4, [0, 0, 0]),
    ("src/backend/StackFrame.c", 1632, 0, 0x5a248f, 4, [0, 0, 0]),
    ("src/backend/StackFrame.c", 1632, 1577, 0x5a27f1, 4, [0, 0, 0]),
    ("src/optimizer/LoopOptimization.c", 1030, 0, 0x6507b1, 4, [0, 0, 0]),
    ("src/optimizer/LoopOptimization.c", 1750, 0, 0x6501b7, 3, [0, 0, 1]),
    ("src/optimizer/LoopOptimization.c", 1752, 0, 0x6501ca, 4, [0, 0, 1]),
    ("src/optimizer/StructMoves.c", 31, 0, 0x5be399, 4, [0, 0, 0]),
    ("src/optimizer/StructMoves.c", 984, 0, 0x5bbe69, 4, [0, 0, 0]),
    ("src/optimizer/StructMoves.c", 1009, 0, 0x5bbdd9, 4, [0, 0, 0]),
];
