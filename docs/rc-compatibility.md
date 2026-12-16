# Native compatibility and package controls

## Existing consumers

The registry archive for Agentamer 0.1.1 identifies `ce658020` in
`.cargo_vcs_info.json`. A source comparison found no changes to the
existing process, PTY, terminal, scheme, Windows or native harness sources.
The lib.rs additions consist of two gated public modules and a private checked JSON decoder. The published process
identity and serialization definitions, PTY ownership and stop behavior,
interactive APIs, hook setup, environment handling, launch errors and
resume code stay in their original modules. No change to native consumer
imports or persisted data is intended.

The default feature remains `runtime`. The native PTY feature now requests
Tokio networking and rustix terminal/time support explicitly. ACP can
therefore reuse asynchronous and Unix facilities without selecting those
extras. The graph comparisons below check normal package versions and
features for each target. The test-only dependency graph would otherwise
obscure the difference between standalone synchronous readers and the
asynchronous client.

The consumer at `scripts/compat-rc.py` resolves `agentamer = "=0.1.1"`
from the cached registry and separately links the current source tree.
Each used the same six standalone native tests, one process binding and
session path test, and the scoped launch example. Both passed on macOS.
The standalone suite spawns a controlled PTY child, removes an inherited
variable, exchanges bytes, resizes, verifies process identity and reaping,
and exercises launch and overlay failures. The added test checks process
binding keys and types and round-trips a live binding. It validates three
harness UUID helpers and scoped agy path selection. These calls reflect
usage in the reference host, scratch session and session identity code.
No real user profile is required. This supplements manual source comparison.
No automated Rust semver tool was installed.

## Reproduction

Use a trusted checkout with both original branch revisions available as Git
objects. Run `cargo fetch --locked` and cache the registry release and
dependencies in advance. The following commands run offline on this Mac.

```sh
python3 scripts/compat-rc.py
./scripts/test-package-consumer.sh
```

The second command needs a clean checkout. It extracts a new archive into
a temporary workspace, checks inclusion of examples, source and guide
files, checks local Markdown links and rejects selected runtime artifact
extensions. It validates all-target Cargo metadata, including absence of
Senate and external path dependencies. The packaging matrix covers the
native runtime, no features, process, ACP, scripted ACP, each reader,
all readers, ACP with readers and all three groups together. The agy test
opens a synthetic database via a direct rusqlite 0.39 bundled dependency,
matching the reference consumer. The script requires one libsqlite3-sys
package. The artifact name checks are limited safeguards, so still inspect
the file list before publication.

## Development measurements

Apple M2 Max, Rust 1.100.1, aarch64-apple-darwin. Each group uses an
independent Cargo project with the candidate lock as its dependency seed.
The shared target cache makes this a size comparison only. Release uses
thin LTO, opt-level s, one codegen unit and stripped symbols. Counts are
unique normal package/version pairs below the library. Linux and Windows
columns reflect resolution for x86_64 GNU Linux and x86_64 MSVC only.
The size probe references process inspection when native hosting is enabled,
ACP spawn with opaque empty argv for ACP, and snapshot calls for all three
readers when enabled. The binaries are linked only. No agent is started by
the size probes. A feature can add little reachable code to a particular
binary despite adding dependencies.

| Probe | macOS | Linux | Windows | Stripped bytes on macOS |
| --- | ---: | ---: | ---: | ---: |
| Registry 0.1.1 defaults | 52 | 53 | 48 | 323,808 |
| Integrated defaults | 52 | 53 | 48 | 323,824 |
| Original ACP 9053c609 | 22 | 23 | 19 | 973,744 |
| Integrated ACP | 22 | 23 | 19 | 1,057,920 |
| Original readers 11033e69 | 31 | 31 | 32 | 1,648,688 |
| Integrated readers | 31 | 31 | 32 | 1,648,864 |
| ACP with readers | 40 | 41 | 38 | 2,304,384 |
| Runtime, ACP and readers | 62 | 63 | 59 | 2,305,440 |

The default and combined reader configurations matched the respective
control package and feature sets on all three targets. Standalone ACP
dropped the unused Tokio fs feature while retaining the same package count.
Individually, Codex and Claude each resolve 22/22/23 normal packages.
Standalone agy resolves 27/26/28 after removing direct serde_json and libc.
The three readers together still require JSON decoding.

Default probe size differed by 16 bytes between registry and path builds.
No new code was found in the native modules. The integrated ACP sample
added 84,176 bytes (8.6%) including the host authorization path and
validation changes. The reader probe added 176 bytes. These combined
differences cannot establish an exact cost for one function. Samples
reflect the RC under development. Recheck the final published artifact
in a standalone workspace after release.
