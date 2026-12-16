# Transcript contract

One explicit native source per observer. JSONL order is physical byte offset and
within-record index. SQLite order must use native step references where available.
Native IDs support semantic reconciliation separately from physical replay.
A poll owns no durable state. Commit its next cursor and consumer changes together.
Changed sources invalidate continuity. Never splice a reset into existing aggregates.

Request usage describes one generation. A snapshot or cumulative counter alone does
not establish another request. Cache-inclusive input is the last observed request
size, never authoritative live occupancy. Unknown fields stay absent. A checkpoint
is evidence of a boundary, a decrease in input alone is insufficient.

Only metadata leaves the decoder. Sidechains remain identifiable and separate.
The embedding application owns policy, retention, authorization and acceptance.
