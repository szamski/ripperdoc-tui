# Several machines

Every machine runs its own `ripd`. Clients on the same machine talk to it over a unix socket. Clients on other machines reach it over a WebSocket, which you have to expose yourself.

## 1. Expose ripd on the remote machine

`ripd --ws` only binds a loopback address (`127.0.0.1:PORT`) and refuses anything else. Put something in front of it that handles TLS and reachability.

**Tailscale (recommended):**

```sh
# on the machine that runs the agents, e.g. "mini"
rip service install --ws 127.0.0.1:7878                     # or run: ripd --ws 127.0.0.1:7878 (`ripd --help` lists its flags)
tailscale serve --bg --https=8443 http://127.0.0.1:7878
rip token                                                   # copy this to the client
```

To stop sharing, remove only that entry (don't run `tailscale serve reset`):

```sh
tailscale serve --https=8443 off
```

**SSH tunnel (no Tailscale):**

```sh
ssh -N -L 7878:127.0.0.1:7878 mini
# then use ws://127.0.0.1:7878 on the client
```

You can also set the listener with `RIPPERDOC_WS=127.0.0.1:7878` instead of `--ws`.

### Tokens

- `rip token` prints the master token (`$RIPPERDOC_HOME/token`, 256 random bits, chmod 600, created the first time ripd starts with `--ws`). There is one token per ripd, not per device.
- **The token is full control of that machine**: anyone holding it can start agents in any directory. Treat it like an SSH key.
- To rotate it, delete `$RIPPERDOC_HOME/token` and restart ripd. Then update every client.
- Webhooks use a separate token, `rip token --hook` (see [routines.md](routines.md#webhooks)). That token opens nothing else.

## 2. Save the host on the client

```sh
rip host add mini wss://mini.example.ts.net:8443 --token-file token.txt
rip host ls
rip host rm mini
```

- `add` connects once and reports `ok` or `offline`. An offline host is still saved (the machine may be asleep). A rejected token is not saved. Adding an existing name replaces it.
- The token comes from `--token-file FILE` (`-` reads stdin), `--token`, or `RIPPERDOC_TOKEN`. Prefer the file or the environment variable, because arguments show up in `ps`.
- Names use `a-z`, `0-9` and `-`. The name `local` always means this machine's socket.
- Saved hosts live in `$RIPPERDOC_HOME/hosts`, one `NAME URL TOKEN` per line, chmod 600.
- `rip host rm` only forgets the host on this client. Nothing changes on the remote machine.

## 3. Use it

```sh
rip --host mini ls
rip --host mini thread new --provider claude --cwd /home/me/app "run the tests"
rip --host mini tail <thread-id>
rip --host mini                     # the TUI, narrowed to mini
rip ls --all-hosts                  # one list, host in the first column
rip ls --all-hosts --json           # each row has a "host" field
```

With `--host`, every path argument is a path on that host and must be absolute.
For one-off use, `--remote URL` (or `RIPPERDOC_REMOTE`) with a token works without saving anything. You can't combine `--remote` with `--host`. A remote client never starts a daemon.

### The merged TUI list

Plain `rip` follows this machine **and every saved host** at once:

- `Ctrl+r` lists the threads of all hosts together, newest first and grouped by project per host. Rows on other hosts show `@mini`.
- If a host goes away, its rows stay, dimmed and marked `offline`, and they come back on their own when the host returns.
- Messages, approvals, `/diff`, `/fork` and the rest go to the thread's own host. `◆ N need you` and `/next` count every host.
- On Home, `Ctrl+p` has a Host row for starting a new thread on another machine. The Dir row then lists folders on that machine.
- `--host` or `--remote` narrows the TUI to one machine.

## Run ripd as a service

So that a machine you only reach remotely always has a daemon:

```sh
rip service install                       # local only
rip service install --ws 127.0.0.1:7878   # also listen for remote clients
rip service install --dry-run             # print the file and commands, change nothing
rip service status
rip service uninstall
```

| OS | What it installs |
| --- | --- |
| macOS | launchd user agent `~/Library/LaunchAgents/dev.ripperdoc.ripd.plist` (`RunAtLoad`, `KeepAlive`) |
| Linux | systemd user unit `~/.config/systemd/user/ripd.service` (`Restart=always`) |

On Linux, run `loginctl enable-linger $USER` once, so the unit keeps running without a login session.

The service file records the `ripd` next to this `rip`, your `RIPPERDOC_HOME`, and the **`PATH` of the shell you ran the install from**. A login service starts with a bare `PATH` and would not find `claude` or `grok` otherwise. If you move those tools, reinstall the service. Logs go to `$RIPPERDOC_HOME/ripd.log`.
A `ripd` already running from a terminal holds the lock until you stop it.

## Routines on a chosen host

A routine belongs to the ripd it was added to. It fires on that machine, in a directory of that machine, whenever that ripd is running:

```sh
rip routine add --host mini --title nightly --at 03:00 --cwd /home/me/app "run the tests"
rip routine ls --all-hosts
```

See [routines.md](routines.md).
