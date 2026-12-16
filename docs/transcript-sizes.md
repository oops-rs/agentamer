# Consumer dependency and release size experiment

These are earlier feature-branch measurements. For the integrated build,
see [RC measurements](rc-perf.md) and [dependency controls](rc-compatibility.md).


Run from the checkout with Python 3, Cargo and the platform `size` utility
on macOS or Linux.

```sh
cargo fetch --locked
python3 scripts/transcript-sizes.py
SHOW_TREE=1 python3 scripts/transcript-sizes.py transcript-agy
```

Each group uses its own temporary workspace and empty target directory.
The only direct dependency is this Agentamer checkout. Cargo resolves the
standalone root offline starting with Agentamer's lockfile. All timed builds
use `--locked --release`, thin LTO, one codegen unit, optimization level
`s` and symbol stripping. Cold time includes code generation and linking
with cached dependency sources. Warm time measures a no-change Cargo
invocation. Rebuild time measures a consumer-only comment edit with
dependencies cached. Release uses Cargo's default disabled incremental
code generation. Times are single wall-clock samples under shared load.
They do not measure source download or isolate compiler CPU time.

The control binary passes its process ID through `black_box` identically in
every group. The used binary additionally retains one call per available
capability with opaque results. It inspects the current process, constructs
a PTY launch and requests a metadata snapshot per enabled parser using the
same dummy path. Builds never execute the probe. Dead stripping can remove
substantial unused runtime code, particularly terminal emulation and async
hosting. Compare the controls for constant behavior and the used sizes for
the cost of linking these specific operations. Neither is an estimate of
an entire application's size.

## Measurements

Apple M2 Max, 12 logical CPUs, 96 GiB, Darwin 27.2.0, Rust 1.100.1
(20ddd0171), aarch64-apple-darwin. Sizes in bytes. Text uses Mach-O
`__text`. Normal counts unique transitive package/version pairs reached
by normal edges including proc macros, excluding probe and Agentamer.
Build counts additional packages reached with build edges enabled.
No dev dependencies. Only the default group uses default features.
Readers enables all three transcript features. Full adds `runtime`.

| Group | Normal | Build | Cold s | Warm s | Rebuild s | Used | Text | Control | Control text |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| default | 52 | 1 | 12.008 | 0.080 | 1.721 | 323968 | 199216 | 322832 | 197296 |
| process | 8 | 0 | 4.535 | 0.057 | 1.653 | 323808 | 198704 | 322832 | 197296 |
| pty | 20 | 0 | 7.363 | 0.065 | 1.693 | 323968 | 199280 | 322832 | 197296 |
| transcript-codex | 22 | 1 | 10.961 | 0.075 | 4.166 | 476464 | 302000 | 322832 | 197296 |
| transcript-claude | 22 | 1 | 7.351 | 0.078 | 4.616 | 422576 | 254128 | 322832 | 197296 |
| transcript-agy | 31 | 6 | 29.729 | 0.115 | 3.542 | 1470960 | 1175984 | 322832 | 197296 |
| readers | 31 | 6 | 21.247 | 0.077 | 2.201 | 1628320 | 1281712 | 322832 | 197296 |
| full | 62 | 6 | 21.011 | 0.087 | 1.901 | 1649184 | 1288816 | 322832 | 197296 |

These development samples were collected during implementation. Re-run
on the exact release revision before setting a budget. A separate agy
repeat took 18.146 s cold, 0.136 s warm and 2.015 s for the edit, with
identical sizes. The timing variance precludes ranking similar groups.
The constant control intentionally leaves Agentamer unused and can
trigger Cargo's unused dependency warning.

## Dependency boundaries

The measured JSONL groups share Serde, serde_json, libc, SHA-256 and
HMAC. Codex enables serde_json's raw value support. Neither group pulls in
SQLite. Adding the agy parser introduces rusqlite and bundled SQLite.
All transcript-only groups excluded Tokio, pty-process and vt100.
Among the three single-reader operations, agy added the most code.
This comparison includes both the database library and parser.
All readers together had the same package counts as agy alone.

After the agy group, the script also adds a direct
`rusqlite = { version = "0.39", features = ["bundled"] }` dependency,
matching the reference embedding application's selection. The resulting
consumer linked, ran, and rejected a missing database without creating it.
`cargo tree -i libsqlite3-sys` showed a single 0.37.0 node reached via
rusqlite 0.39.0 by both consumers. This checks the combination in isolation.
It does not exercise the application's complete dependency graph.
