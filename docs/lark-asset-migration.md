# Lark asset cache migration

The production runtime and install wizard use the native asset command. Until
the marker is installed, asset initialization fails without uploading. Older
versions do not preserve unknown outcomes and must not run concurrently.

The native asset uploader requires an explicit one-time migration. Older
versions that do not acquire `lark-assets.json.lock` cannot be detected or
locked by the new process.

1. Stop every Twinny instance and install wizard using this home, including
   services, scheduled tasks and other machines sharing the home. Prevent old
   versions from starting again. Use a trusted local filesystem; the home and
   runtime directory must not be writable or replaceable by untrusted users.
2. Verify no asset upload is still in flight. Preserve
   `runtime/lark-assets.json`. An `outcomeUnknown` entry requires remote
   verification; do not delete it or retry merely because the process stopped.
3. If `runtime/lark-assets.json.lock` exists, remove the empty lock directory
   only after confirming every owner has stopped. Do not remove the persistent
   `.owner` file while a new process may be running.
4. Write the exact UTF-8 bytes `old-instances-stopped-v1\n` to
   `runtime/lark-assets-migration-v1`, then start only versions using the
   shared lock protocol. For example, in PowerShell with the Twinny home in
   `$twinnyHome`:

```powershell
[IO.File]::WriteAllText((Join-Path $twinnyHome 'runtime/lark-assets-migration-v1'), "old-instances-stopped-v1`n", [Text.UTF8Encoding]::new($false))
```

The marker records an operator assertion; it cannot prevent an old binary from
being launched afterwards. Before rollback, stop all new instances and remove
the marker. Do not run either version concurrently with an unlocked old client.
The interactive installer requests this assertion. The agent installer accepts
it only through `--confirm-old-instances-stopped`; an empty or newly created
home alone is not proof that an old service cannot start.
Inspect and reconcile unknown results before making any retry decision.
The native command also retains an unknown entry after a server rejection;
verify the remote outcome before an operator changes that entry. A stopped
process does not by itself establish that an upload had no effect.
