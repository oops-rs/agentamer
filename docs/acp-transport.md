# ACP transport

[ACP v1 stdio](https://agentclientprotocol.com/protocol/v1/transports)
uses one UTF-8 JSON-RPC 2.0 message per newline. The same codec drives
`start` on caller-provided asynchronous streams. Agent requests can have
integer or string IDs. Agentamer allocates unsigned integer IDs for its own
requests and requires the same wire type on replies. A response must contain
exactly one of result and error. A null result is a result. Method handling,
session identity validation and duplicate response handling belong to the
session engine.

An I/O task runs both directions concurrently. Dropping a receive future
in the session engine leaves any partial frame with this task. On malformed
JSON, invalid UTF-8, an invalid envelope, truncated final frame, excessive
size or transport error the connection ends. The engine receives a fixed
error category. An empty stream ends without a framing error. Clean EOF
during a pending operation still leaves the operation unconfirmed. Avoid
retrying a prompt based on transport failure alone.

## Resource bounds and cancellation

* Frames have a 4 MiB limit including the newline. A separate preflight
  rejects inputs with more than 65,536 commas and opening container delimiters
  outside strings. This caps amplification from arrays of small values.
* Four decoded messages fit in the receive queue. A slow session loop
  suspends the reader while the writer can still run. One extra decoded
  message may be waiting to enter the queue. These bounds describe the
  codec alone. JSON trees can occupy more space than their wire bytes.
* Sending serializes into a bounded buffer. The writer accepts up to
  32 queued frames with an 8 MiB combined wire budget including a frame
  in flight. Enqueue failure is synchronous. This prevents a stalled peer
  from indefinitely blocking the session loop in an outbound send.
  Enqueue success proves only local acceptance.
* The task can be aborted while a write is in progress. On teardown both
  streams are discarded together. No partial write is resumed on a new
  connection, and shutdown does not promise to flush pending frames.
  Callers should isolate the peer and treat protocol content as private.

## Compatibility and ablation

The reference at `3f4867694738c580a0ffab9561d5f4d644155e98` allowed
64 MiB input frames, skipped malformed lines and traced their contents.
The stricter decoder rejects stdout banners. Agents must send diagnostics
on stderr. Large inline files may exceed the new cap.

In an isolated macOS test using a one-byte Tokio duplex stream, the original
writer accepted 1,000 additional notifications after the peer read only
the first byte. With the new queue, 32 additional small notifications were
accepted and the next refused. Incoming updates still progressed during
that stall. The separate byte limit refused a third near-4 MiB frame with
queue slots left. A slow receiver observed 100 ordered replies without loss.
These are deterministic capacity tests, independent of throughput.

Run the synthetic transport suite using
`cargo test --locked --no-default-features --features acp --lib acp::rpc`.
