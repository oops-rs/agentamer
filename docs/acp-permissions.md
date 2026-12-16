# ACP permissions and live observations

## Pending permissions

An agent sends `session/request_permission` with a tool call and options.
The [ACP v1 schema](https://agentclientprotocol.com/protocol/v1/schema)
distinguishes single-use and persistent options. The agent owns their IDs
and applies their effects. This client does not cache grants. A missing
tool call ID, unknown option kind, blank or duplicate option ID, or option
count outside 1–256 invalidates the whole request.

| Built-in mode | Read, search, think, fetch | Edit, move, delete | Execute, switch mode | Other or unrecognized |
| --- | --- | --- | --- | --- |
| Ask (default) | ask | ask | ask | ask |
| ReadOnly | allow once | reject once | reject once | reject once |
| AutoEdits | allow once | allow once | ask | ask |
| AllowAll | allow once | allow once | allow once | ask |

Without an allow-once option an automatic grant becomes a question.
Without reject-once an automatic rejection becomes cancellation. A persistent
option requires explicit selection by the embedding application. An agent
can mislabel operations. Even fetch can disclose local data. Only use
automatic modes with agents whose classification and implementation you
trust. A tool's name, category, parent prompt and registration all fail
to establish authority or confinement.

Use `Policy::new(mode).with_decider(callback)` to replace the table.
The callback receives the full sensitive `&PermissionRequest` and returns a
`Verdict`. Keep it short, synchronous and free of blocking I/O. To delegate,
return `Verdict::Ask`, then route `AcpEvent::PermissionRequested` to the
authorized decision maker. Bind the request to the originating live handle
and its local numeric ID. Authenticate remote decisions yourself. Pass
the matching option ID or cancellation and a `Resolver` to
`AcpHandle::resolve`. A false result means the reply was not accepted.
Discard pending approvals when the turn or connection ends. Never reuse
IDs across process restarts. A callback selecting a nonexistent ID is
treated as cancellation.

Agent requests for host filesystem and terminal services use separate
capability checks. A callback cannot turn those capabilities on. Use
explicit configuration and see [host services](acp-services.md).
The protocol itself cannot constrain the native executable's access
to the host. Use an OS sandbox if needed.

## Metadata boundary

`AcpEvent` retains protocol content including agent thoughts, messages,
tool arguments, output, display labels and configuration. Its serialized
form and display helpers like `ToolCall::text` are sensitive. For a live
observer, pass only `event.metadata()` to the observer and drop the
original. `AcpMetadata` has no free-form strings and omits thought content
and size. Session association and replay state belong to the caller.
There is no disk or transcript dependency.

| Native event | Mapping for a transcript consumer |
| --- | --- |
| Replaying, Ready | Mark historical observations until successful readiness. Exclude replay from live counts |
| TurnStarted | Scope the client turn number to this connection. Preserve the host versus person label |
| UserMessage, AgentMessage | Count UTF-8 bytes of chunks, which may include rendered resource links. Avoid counting echoed prompts twice |
| ToolCall, ToolCallUpdate | The latter is a merged state. Use the native call ID from a privileged adapter for correlation. Count one terminal state per call |
| Usage | Use `size` as context capacity and `used` as session context occupancy. Both are unsigned token counts, including zero |
| TurnEnded, Closed | Preserve stop reason, failure and interruption separately. These do not establish business acceptance |

ACP v1's `usage_update` has no required generation identity or breakdown
of request tokens. The adapter ignores optional monetary cost and
extensions. Missing updates mean unknown context. A drop in occupancy
cannot prove compaction. No usage or compaction values are synthesized.

## Decision checks

Run `cargo test --locked --no-default-features --features acp --lib acp::permission`
and repeat with `acp::protocol`. Holding the tool and mode fixed, removing
the one-time grant prevents automatic approval even when a persistent option
is present. Installing an explicit callback allows that option, while a
nonexistent ID produces cancellation. The projection tests separately remove
the context size field and verify the decoder returns no observation instead
of inventing zero. Synthetic sensitive markers are absent from metadata and
debug output.
