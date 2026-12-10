# Several machines

## One rip, several machines

Every machine runs its own `ripd`. Run `rip` only on the machine you sit at (the Mac): the threads of the linked hosts show in the same list, and messages and approvals go to the host of the thread. You do not start `rip` on the VPS, and you do not open the VPS in Rex to work there. A Rex connected to the VPS is only a shell on it.

Clients on the same machine talk to it over a unix socket. Clients on other machines reach it over a WebSocket, which you have to expose yourself.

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

### Link in one step

`rip host invite` on the machine to link prints the line to paste on the other one; `rip host link` is `add` that also has to reach the host, so a typo or an asleep machine is an error at once and nothing is saved:

```sh
# on "mini", the machine to reach (its ripd runs with --ws, see above)
rip host invite --name mini
# Paste this on the other machine. It holds this machine's token ...
rip host link mini wss://mini.tail1234.ts.net:8443 3f9a...

# on the machine that will use mini: paste it
rip host link mini wss://mini.tail1234.ts.net:8443 3f9a...
# ok       mini  saved  ripd 0.1.0
```

- The address is `--url`, else this machine's tailscale name with the port of `tailscale serve --https=8443` above (a note says so; change the port in the line if you used another), else the placeholder `wss://HOST:8443` to edit. The name is `--name`, else the tailscale or machine name.
- The line holds the token (full control of the machine, see above). Paste it over a channel you trust. The token can also come from `--token-file FILE` or `RIPPERDOC_TOKEN` instead of the last argument, which keeps it out of the shell history and the process list.
- A rejected token or an unreachable address is an error and nothing is saved; the message says which. `add` stays for a host that is only offline for now.
- It is one-way: the machine that runs `link` can use the other one. For both directions, invite from each side.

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

- `Ctrl+r` lists the threads of all hosts together, one flat list, newest first. Each row names its project folder, and rows on other hosts show `@mini` on their second line.
- If a host goes away, its rows stay, dimmed and marked `offline`, and they come back on their own when the host returns.
- Messages, approvals, `/diff`, `/fork` and the rest go to the thread's own host. `◆ N need you` and `/next` count every host.
- On Home, `Ctrl+p` has a Host row for starting a new thread on another machine. The Dir row then lists folders on that machine.
- `--host` or `--remote` narrows the TUI to one machine.

## Agents delegating to another machine

An agent thread here can start work on a linked machine and get the answer back, with the same tools it uses for local threads (`thread_create`, `thread_send`, `thread_read`, `thread_list`). Each takes an optional `host`: a name from `rip host ls`; absent or `local` means this machine.

```text
thread_create  host=mini  cwd=/home/me/app  prompt="run the tests and report"
→ created thread mini/3c1e…; you get a message here when it finishes a turn
...
[ripd] thread mini/3c1e… (run the tests and report) finished:
All 212 tests pass.
```

- `cwd` is required and is a path on that machine. The thread runs there with that machine's defaults (agent, model and permission mode as its ripd and `claude` have them), not with this thread's. Its own approvals wait for you on that machine.
- Threads of another machine are written `host/id`, as in the TUI. Pass that back as it is to `thread_send` and `thread_read` (the `host` argument is then not needed), or give the host and an id or unique prefix.
- You are told as for a local thread: one message when its turn ends (`finished` or `failed`, with a short excerpt of its last answer; `thread_read` has the whole), and one when it stops for an approval or a question, since nobody on this side can answer that. The other machine needs no way back here; it never learns who asked.
- The limits are the same, counted here: at most 20 messages an hour from one thread to one remote thread, ten threads at work on other machines per agent, and threads made by agents nest at most 3 deep. That depth counts the chain across machines: the remote thread knows how deep it is, and its own agent cannot get past 3 either.
- The agent never sees a token: `rip mcp` reads `$RIPPERDOC_HOME/hosts` and connects itself.

How it works: `rip mcp` calls the other ripd directly, and asks this machine's ripd (`remote.begin`, `remote.track`) for the limits and to follow the thread. Following has to outlast the agent's process, so ripd keeps a row per thread still to report (`remote_threads`) and runs `rip host wait HOST THREAD` for each, which polls the other ripd every 2 seconds. When ripd restarts or reloads, it starts them again from the rows, so a thread that finishes meanwhile is still reported. A row ends with the report; messages to a thread that is reported already add it again. If the host or its token is removed, or the thread deleted over there, the creator gets a message saying it can no longer be followed.

Limits of this: a message sent in the very instant the previous turn ended may go unreported (`thread_read` shows the answer); an offline host is waited for without end.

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
