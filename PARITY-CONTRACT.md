# Parity contract — ioquake3 → Rust port

This file is the standing agreement for the port. The differential harness
enforces it; `PORTING.md` is the reviewer-facing companion (item
correspondence, intended divergences, quirks kept, follow-ups, verification).

## End state

**A — replacement.** The deliverables are standalone Rust crates and binaries:
`ioq3ded`, `ioquake3`, the renderers, game/cgame/ui modules and QVM tools.
The C implementation is deleted after cut-over (phase 5). There is no
permanent C migration layer.

The one external interface that survives by design is the existing Quake III
compatibility surface the project must keep: QVM bytecode/syscall interface,
network protocol, demo/dmap/pk3 and other on-disk formats, console/config
commands. Those are compatibility contracts of the product, not scaffold
bindings, and they are part of parity below.

## Four questions

- **Unit of parity.**
  - At the module seam during the port: one exported function or stateful
    codec/buffer operation over a canonical input, compared against the
    compiled C source for identical output bytes, return values, and state
    flags. The first vertical slice's unit is one call to the ported leaf
    functions in `ioq3-qcommon` (`md4`, `md5`, `huffman`, `msg` non-delta IO
    and usercmd delta), with buffers and structs supplied by the harness.
  - At the product seam after cut-over: one process invocation — argv,
    console/stdin, config/files, network packets, demo/QVM inputs — versus
    stdout/stderr, exit code, files written, packets/bytes emitted and game
    state. One harness operation per unit.
- **Acceptable differences.**
  - Log wording, diagnostic formatting, and the order of independent log lines
    (the message class must stay).
  - Wall-clock timing, benchmark numbers, scheduler interleaving, memory
    addresses and allocation sizes reported only in debug output.
  - The absolute checkout path and OS-specific temporary file names when the
    contract is path structure, not location.
  - Rust-side error *type* naming, as long as error class and observable
    behavior match; process-abort on invalid programmer input may instead be a
    clean error/overflow flag where this contract explicitly records it (the
    first slice records `MSG_WriteBits`/`MSG_ReadBits` invalid-bit errors).
- **Unacceptable differences.**
  - Exit codes and error classes; silently narrowed or widened input
    acceptance.
  - Any byte of network protocol, demo playback/capture, msg bitstreams,
    compressed data, checksums/MD5 digests, or serialized file artifacts.
  - Numeric results, floating-point bit patterns where observable, PRNG
    sequences for a fixed seed, and ordering a caller can branch on.
  - QVM bytecode/VM semantics, game/cgame/ui syscall behavior, or physics and
    game-rule state transitions.
  - Memory-safety behavior on malformed input: malformed input must remain a
    clean, bounded error/crash-free path, not UB.
- **Measurement.**
  - The differential harness compiles the untouched C sources as a reference
    library and runs the same generated and recorded corpus through both
    implementations, comparing outputs and reporting the denominator (number
    of compared cases/differences). It runs from phase 3 onward on every
    commit (`cargo test`), not once at the end.
  - First vertical slice baseline: deterministic generated corpus plus
    boundary/error cases for `md4`, `md5`, adaptive Huffman
    compress/decompress, `MSG_*` bit/string/number/usercmd serialization, and
    `MSG_HashKey`; zero unacceptable differences over the reported count.
    Source-side undefined behaviour (specifically C `Huff_Compress` reading an
    uninitialized `seq` byte at truncation/byte-boundary cases) is not part of
    the contract: those input cases are reported as skipped-by-contract and
    the Rust side keeps a deterministic zero-filled scratch buffer.
  - Whole-product waves add recorded Q3 inputs (demos, packet traces, config
    and server scripts, pk3/BSP/MD3/assets) and compare process outputs and
    artifacts. Done means zero unacceptable differences on the named corpus
    and a green property run.

## End-state mechanics

- Rust code lives in the flat workspace `crates/<name>/` layout and inherits
  `[lints] workspace = true`; the repo posture is in `docs/agents/rust.md`.
- Generic third-party libraries (`zlib`, `jpeg`, `ogg/vorbis/opus`, `curl`,
  `SDL2`, `OpenAL`, OpenGL bindings) are replaced by Rust crates or system
  FFI; they are not ported by hand. Quake-specific C code is ported.
- Source C code stays in place while both implementations run; phase 5 cuts
  over and deletes C. No improvements or bug fixes are bundled silently:
  source bugs kept for parity are listed in `PORTING.md`, fixes become
  follow-ups or dated contract changes.
- Every change to this contract is recorded here with date and reason, and
  the harness is updated in the same change.
