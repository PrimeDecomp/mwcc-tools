# The one object crates/mwcc-wasm/tests/linker.rs links. Rebuild start.o with
# powerpc-eabi-as -mgekko -o start.o start.s
.text
.global __start
__start:
    blr
