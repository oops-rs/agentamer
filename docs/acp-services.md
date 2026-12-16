# ACP host services

File and terminal callbacks grant the peer access to the host. Leave them
disabled for untrusted peers. Enabling reads lets the peer obtain file
contents, including credentials inside the workspace. Writes and terminal
creation additionally require `AllowAll`. An agent permission reply never
enables a disabled service. Callback errors omit file names, terminal
arguments, environment values and file contents. Successful replies are
sensitive.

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
have a single link. Writes can create missing parent directories. Truncation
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
