# Transcript parity across builds

Run from a Unix checkout with Git history, Python 3.10+ with SQLite, tar and
the locked Cargo dependencies cached locally.

```sh
python3 scripts/simd-parity.py /path/to/candidate
# Or compare several source trees against the same reference
python3 scripts/simd-parity.py /path/to/{base,lines,sha,both,hw,combined}
```

The script archives cde8cf0d9ef12020c13a7cd56d4d092d14d214ae and copies
each candidate's source, examples, manifest and lockfile into separate temporary
directories under target. Each builds its own release probe offline with all
three transcript readers and content enabled, without default features. The
probe uses Agentamer's public API and has no direct digest dependency.

Each pair shares synthetic files because bindings include the path and file
identity. A fresh process reads each page using the other build's previous
cursor. The harness compares raw serialized responses including next and
earlier cursors, page flags, bytes read, positions, event indices, kinds,
fingerprints and fixture blocks. These are per-run golden bytes. Recreating
the files changes bindings and timestamps.

- Codex and Claude cover LF offsets around multiples of 16, 32, 64, 8192
  and 32768, a four-byte character split across forward and reverse buffers,
  and an incomplete character completed by append. Whole and four-record
  walks must reproduce the expected positions and content.
- Python independently computes Unix bindings, JSONL anchors, Codex argument
  HMAC-SHA256, agy step and generation marks and the recent request ID hash.
  Step hash inputs include 55, 56, 63, 64, 65, 119, 120, 127, 128 and 129
  bytes to exercise padding transitions.
- The same agy metadata, content and reverse cursors must resume unchanged,
  then return Reset after a same-length one-byte edit to their retained row.

On aarch64-apple-darwin the supplied base, memchr only, SHA-256 0.10.9 asm
only, both, agy-only SHA-256 0.11.3 and memchr plus agy 0.11.3 snapshots
passed. This compares observable behavior for these fixtures. It does not
verify instruction dispatch, other architectures, performance, every event
field or edits outside the retained mutation window.
