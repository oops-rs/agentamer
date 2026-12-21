# H6 consumer experiment

Library source remains bfcb63fd48d632648829af8052ea10f54b2b6293.
The experiment branch adds test material only. The Senate control is
ae1c395e909a5d9972568b0b3d0912662da3380f. Its Cargo.lock SHA-256 is
95eb1993006271424362636ecd7e7996f8e06ae93500680d7377a3abab55c46c.
All examples use synthetic, disposable files. Keep portable-transcript off.

## Replay on an offline machine

Extract h6-offline.tar.gz and h6-acceptance.tar.gz in a fresh directory.
Use the offline-kit README.txt commands first to configure and validate
the extracted library. The first command below starts in that same library
directory. Use a disposable HOME and working Rust toolchain.

    cp ../../acceptance/ae1c395e/edge.rs tests/
    H6_CASES="$PWD/../../acceptance" cargo test --locked --offline --no-default-features --features transcript-claude,transcript-codex,transcript-content --test edge
    cd ../../acceptance
    shasum -a 256 -c SHA256SUMS

For migration, additionally provide the cached registry 0.5.0 crate and
its dependencies. From acceptance/ extract the pristine source beside it
and run once. Keep the same absolute path and inode between binaries.

    tar -xzf ../offline-kit/h6-source.tar.gz -C ..
    sh ae1c395e/migration.sh

For Senate replay use the coordinator's dependency cache, including the
RC test dependencies, and a local repository containing the pinned commit.
The Agentamer vendor directory covers Agentamer standalone only. From
acceptance/ with the pristine agentamer-h6/ sibling run the following.
The final argument must be a new directory at the indicated level.

    python3 ae1c395e/run.py /path/to/senate ../agentamer-h6 ../scratch
    diff -qr ../scratch/bounded/export ../offline-kit/expected
    diff -qr ../scratch/bounded ../scratch/full

run.py extracts the exact commit without using the Senate working files.
It applies a path override in the scratch root, appends the two synthetic
probes and runs the stock exporter. The second arm also calls
`Source::verify_jsonl_prefix()` before both JSONL opens in
timeline/content.rs. This reaches the path-based and authorized readers.
The opt-in binds checkpoints to the source policy. The agy source is unchanged.

## Assertions

* The registry reader accepts its own restored BothCursor. The candidate
  deserializes those four nonempty checkpoints but returns Reset, even
  without another write. Rebuild once on upgrade and on policy change.
  Invalidate host stamps too, since an unchanged stamp can bypass polling.
* Compare Watch ordered by seq to a fresh page and Search documents and
  usage to an independent clean index. At zero-based step 10 in both
  lifecycles, seq 5 must appear once as `first reply` after recovery.
  The raw RC Watch exporter reports error. Its daemon maps failed reads
  to reset. First Search refresh clears the index and reports more=false.
  Drop old view and queued deltas, reauthorize and reopen. Schedule one
  bounded rebuild, then compare again. Expose rebuilding separately from
  an empty completed result.
* long/ preserves all slot numbers by padding the first and last JSON
  records in step 09 with 1 MiB of whitespace each. Step 10 mutates the
  middle and appends on the same inode. Both edge windows still match.
  Default Watch and the reopened index retain stale uppercase text until
  the host supplies independent invalidation. The full-prefix arm resets
  both. Reopening and rebuilding restores fresh order, documents and usage.
* Withdrawal and restoration use the real Search visibility map with
  expected hit counts 1, 0, 1. Page and Watch gates simulate host policy.
  Discard cached and queued output before reuse. Check the grant, principal
  and source generation before delivery. No live daemon or OS ACL claim.
* See docs/h6/README.md in the candidate for the benchmark. Full verification
  is linear per edge and can be quadratic over small pages. The 50 MiB RC
  test checks logical offsets only. It cannot establish physical read costs.
