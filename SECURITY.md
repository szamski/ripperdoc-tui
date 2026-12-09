# Security

## Reporting a vulnerability

Please don't open a public issue for a security problem.
Report it privately through GitHub: the **Security** tab of this repository, then **Report a vulnerability**.

Include what you found, how to reproduce it, and the output of `rip doctor --json` (remove tokens and hostnames).

## Supported versions

Only the latest release gets fixes.

## What matters most

- `ripd --ws` and its bearer tokens (`token`, `hook_token`), including `POST /hook/<routine>`.
- The ripperdoc home (`$RIPPERDOC_HOME`, chmod 700) and the unix socket in it.
- Approvals and "always allow" rules: anything that lets an agent run a tool without asking.
