# ACP consumer ablation

These are earlier feature-branch measurements. For the integrated build,
see [RC measurements](rc-perf.md) and [dependency controls](rc-compatibility.md).


Each probe uses an independent temporary Cargo workspace, an empty target
directory and one path dependency. The script starts resolution from the
corresponding repository lockfile and uses Cargo offline. Prepare cached
dependencies first. The comparison needs Git history for the Agentamer
baseline. Only the Senate group needs a separately supplied local checkout.

```sh
cargo fetch --locked
SENATE=/path/to/senate python3 scripts/acp-sizes.py
GRAPH_ONLY=1 SHOW_TREE=1 python3 scripts/acp-sizes.py base-default default acp
```

Agentamer base is `ce658020a881c97e58dd6efa8c305fa1e98a63d0`.
Senate is `3f4867694738c580a0ffab9561d5f4d644155e98`, using its
`crates/senate-acp` directly without enabling the fake agent.
The ACP development samples may vary with subsequent source changes.

## Dependency graphs

Each cell counts direct normal / additional transitive normal / additional
build-only package-version pairs, excluding the consumer and library.
Proc macros contribute normal edges. Cargo resolves each target separately.
The table reflects dependency resolution only for Linux and Windows.

| Configuration | aarch64-apple-darwin | x86_64-unknown-linux-gnu | x86_64-pc-windows-msvc |
| --- | --- | --- | --- |
| Senate ACP | 5/20/0 | 5/20/0 | 5/19/0 |
| No features, base and branch | 0/0/0 | 0/0/0 | 1/1/0 |
| Process, base and branch | 2/6/0 | 2/6/0 | 2/7/0 |
| Default, base and branch | 13/39/1 | 13/40/1 | 11/37/1 |
| ACP, custom or metadata | 5/17/0 | 5/18/0 | 5/14/0 |
| Runtime + ACP | 13/39/1 | 13/40/1 | 11/37/1 |

The initial ACP-only graph included an extra transitive normal package
on each target. Moving Tokio networking and rustix terminal and time
features to the PTY feature removed socket2 from standalone ACP.
On macOS the five direct dependencies are anyhow, rustix, serde,
serde_json and Tokio. Windows substitutes windows-sys for rustix.

The script compares the entire Cargo tree with feature lists below the
library root for each disabled group against its base. The three disabled
groups matched on every target. Enabling both ACP and runtime allows
existing dependencies to be shared. Equal package counts alone cannot show
which code paths are linked.

## Release probes

Darwin 27.2.0, Apple M2 Max, 12 logical CPUs, 96 GiB, Rust 1.100.1
(20ddd0171), aarch64-apple-darwin. Release profile uses thin LTO, one
codegen unit, optimization level `s` and symbol stripping. Binary and Mach-O
`__text` section sizes are in bytes. Cold is the first locked release build,
warm is an unchanged build, and edit forces a consumer rebuild with a
comment-only source change. No network or dependency fetch time included.
Timings are individual wall-clock samples under concurrent development
load. The variance is too high to rank close timings.

The empty control passes the process ID to `black_box`. Process and default
inspect the current process. Each ACP group passes an opaque empty argv to
`spawn` and attempts to receive a single event on the success path. Custom
installs a permission callback returning `Verdict::Ask`. Metadata also
passes `event.metadata()` through `black_box` with the built-in policy.
Runtime + ACP uses the minimal ACP code unchanged. The binaries are linked
only. These numbers describe reachable code for the specific calls.
Unused runtime capabilities can be stripped. See the separate performance
experiment for actual protocol execution.

| Probe | Cold s | Warm s | Edit s | Binary | Text |
| --- | ---: | ---: | ---: | ---: | ---: |
| Senate ACP | 11.186 | 0.063 | 2.481 | 960416 | 543044 |
| Base none | 2.469 | 0.071 | 2.611 | 322832 | 197296 |
| None | 2.082 | 0.057 | 1.948 | 322832 | 197296 |
| Base process | 5.694 | 0.056 | 1.703 | 323808 | 198704 |
| Process | 8.717 | 0.058 | 1.708 | 323808 | 198704 |
| Base default | 12.348 | 0.158 | 2.460 | 323808 | 198704 |
| Default | 9.931 | 0.189 | 3.074 | 323808 | 198704 |
| ACP | 10.867 | 0.070 | 3.538 | 971376 | 554804 |
| Custom | 9.987 | 0.076 | 2.407 | 972224 | 556980 |
| Metadata | 9.321 | 0.076 | 2.467 | 972288 | 557492 |
| Runtime + ACP | 17.556 | 0.078 | 3.143 | 971744 | 555396 |

Disabled probes matched their baseline binary and text sizes.
The minimal ACP probe was 10,960 bytes larger than the Senate probe.
The custom and metadata samples were respectively 848 and 912 bytes
larger than minimal. Link layout and concurrent implementation edits
can affect small differences. These are sample deltas across builds,
not per-event memory costs.
