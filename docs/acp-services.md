# ACP host services

File and terminal callbacks grant the peer access to the host. Leave them
disabled for untrusted peers. Approving a read can expose credentials
inside the workspace. An agent permission reply never enables a service. Callback errors omit file names, terminal
arguments, environment values and file contents. Successful replies are
sensitive.

## Independent decisions

1. Policy determines replies to agent permission requests. A custom
   decider replaces the built-in table. Prompt origin confers no authority.
2. The read_files, write_files and terminal flags request capabilities.
   The client advertises only requested, implemented capabilities with
   an installed authorizer. All flags default to false.
3. Config::authorize_host installs an async decision function. The host
   must approve each read, write or terminal creation individually.
   Output, wait, kill and release act on existing session-local terminals.

| Permission mode | No flags or no callback | Reads | Writes on Unix | Terminal creation |
| --- | --- | --- | --- | --- |
| Ask | Disabled | Decide each | Decide each | Decide each |
| AutoEdits | Disabled | Decide each | Decide each | Decide each |
| ReadOnly | Disabled | Decide each | Decide each | Decide each |
| AllowAll | Disabled | Decide each | Decide each | Decide each |
| Custom | Disabled | Decide each | Decide each | Decide each |

Each service column assumes its own flag and an installed callback.
For a read-only seat select ReadOnly **and** leave write_files and terminal
disabled. The [interactive example](../examples/acp_workspace.rs) passes a
validated write to a synthetic approval UI and keeps terminal execution off.

A HostRequest carries the native session ID, process-local connection ID,
per-connection operation ID, turn, canonical root and a copy of validated
arguments. Treat the entire request as sensitive. A grant is consumed
once by the original actor. Changing the callback's copy cannot redirect
the operation. Never cache grants by tool name, displayed path or peer ID.

Up to 16 decisions can be outstanding. Further requests get a protocol
error. The decision deadline defaults to 60 seconds after validation.
Deny, timeout or an interrupted task fails the individual request. Never
block the executor while waiting. A callback may enqueue a command or
forward the request with a fresh oneshot sender. Return Deny if the UI
drops its sender. Concurrent answers can arrive out of order. The actor
checks queued commands and peer messages before applying results. A peer
continuously flooding the connection can delay dispatch. Turn completion,
cancellation, disconnect and shutdown invalidate outstanding grants and
drop their futures. Discard external prompts when their reply receiver
closes. Cancellation cannot roll back an operation already dispatched.

## Files

The root must exist at session setup. Supply a canonical absolute workspace
and keep its parent directories trusted. Paths may be relative to that
directory or absolute under the requested or canonical root. Parent
components, NUL, paths over 8192 UTF-8 bytes and paths over 128 components
are refused. File text must be UTF-8. The 512 KiB limit applies to the
whole file on read and the requested content on write, leaving space for
JSON escaping in the transport. A range uses one-based `line`, a line
count `limit` and preserves line endings. Zero limit gives an empty string.

On Unix a pinned directory descriptor and component-relative opens with
`O_NOFOLLOW` reject links, including dangling links. Regular files must
have a single link. Existing write targets must be readable during
validation. A file or the nearest existing parent stays pinned until
the decision. Execution reopens the target and compares device and inode.
Creation uses exclusive opens and can create missing parent directories.
An approval concerns the submitted bytes and file identity. It does not
bind an earlier version of the file contents. Truncation
and writing occur on the checked handle. There is no atomic publication,
snapshot, rollback on cancellation or locking against another writer.
Filesystem work uses the blocking pool. Once started it can outlive a
cancelled callback. Keep mount points, directory moves and link creation
under host control. Descriptor checks cannot prevent an authorized open
file from subsequently being moved or linked elsewhere.

Windows reads use canonical containment checks and open the final component
without following a reparse point. These checks require trusted directories
without concurrent junction replacement or hard links to sensitive files.
Writes are unavailable on Windows. The Unix descriptor checks have no
equivalent in this implementation.

## Terminals

A terminal grants arbitrary command execution as the host account.
The workspace constrains the requested working directory. A process can
access everything its OS permissions permit, change directory, invoke a
shell explicitly, use the network or launch children. A separate OS sandbox
is necessary for isolation. The working directory must remain stable from
resolution through process creation.

The callback receives the canonical executable, literal arguments, canonical
working directory, supplied environment and effective output limit. On Unix
bare names resolve through /usr/bin and /bin, independently of peer PATH.
The executable and directory are rechecked after approval. Modification
time is checked on the executable. Protect the executable, its interpreter,
workspace and parent directories from concurrent changes through spawn.
Windows checks creation time on the target and requires a stable tree.

Commands receive literal arguments, null stdin, piped stdout and stderr,
and no PTY. The child starts with a cleared environment. Unix supplies a
fixed `PATH=/usr/bin:/bin`. Explicit variables override these defaults.
Omit variables to leave them unset. Windows requires an absolute .exe path.
The command is limited to 8192 bytes, with up to 256 arguments and 256
environment entries. Values and individual arguments have a 32768-byte
limit and variable names have a 256-byte limit.

Each session permits eight terminals including unreleased results and
children still being reaped. Terminal IDs are session-local. Standard
streams are merged in arrival order. A terminal retains up to 512 KiB,
or the smaller requested byte limit, dropping the oldest bytes at UTF-8
boundaries. Invalid sequences are replaced when displaying text. Multiple
waiters can observe the exit. Kill retains output. Release invalidates
the ID immediately, so a second release returns an unknown-ID error.
Releasing, disconnecting or shutting down requests termination. On Unix a
kill request targets the live child's process group and the direct child.
Windows targets the direct child. Escaped descendants and children remaining
after the leader exits can survive. Pipe draining after exit is bounded
to 250 ms per stream, with truncation reported on timeout. Graceful
shutdown allows two seconds for cleanup. A dropped runtime cannot promise
synchronous reaping.
