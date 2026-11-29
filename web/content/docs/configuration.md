---
title: Configuration
description: "Every file Pulpo reads, every setting in them, and their defaults. Pulpo works without editing any of them."
section: Reference
order: 17
---

Every file Pulpo reads, every setting in them, and their defaults. Pulpo works without editing any of them.

## Files

| File | Sets |
| --- | --- |
| `~/.config/pulpo/agents.toml` | [The agents you can run](#agentstoml) |
| `~/.config/pulpo/repos/<repo>.toml` | [How a repository's isolated workspaces are set up](#repository-settings) |
| `.worktreeinclude`, at a repository's root | [Ignored files to copy into isolated workspaces](#worktreeinclude) |

`XDG_CONFIG_HOME` moves `~/.config`.

## agents.toml

Lists the [agents](/docs/agents) Pulpo can run: any program that speaks the Agent Client Protocol (ACP) over its standard input and output. Pulpo writes the file the first time it needs it:

```toml
[[agent]]
name = "Claude"
# Runs the adapter itself: under plain npx, npm stays as its parent and holds about 44 MB.
command = "sh"
args = ["-c", "exec \"$(npx -y -p @agentclientprotocol/claude-agent-acp -c 'command -v claude-agent-acp')\""]
resume = ["claude", "--resume", "{session}"]

# [[agent]]
# name = "Codex"
# command = "npx"
# args = ["-y", "@agentclientprotocol/codex-acp"]

# [[agent]]
# name = "Gemini"
# command = "npx"
# args = ["-y", "@google/gemini-cli", "--experimental-acp"]
```

Each `[[agent]]` has these fields:

| Field | Default | Does |
| --- | --- | --- |
| `name` | Required | The name shown in Pulpo. A workspace's chat finds its agent by this name |
| `command` | Required | The program to run, found on your login shell's `PATH`. Run directly, not through a shell |
| `args` | `[]` | Its arguments |
| `env` | None | More environment variables, like `env = { API_KEY = "…" }`, added to the workspace's |
| `resume` | None | A command that resumes a session, `{session}` being its id. Pulpo doesn't run it |

The agent runs in the workspace's folder, with the workspace's [environment variables](#environment-variables). What it prints on its standard error goes to `~/.local/state/pulpo/chats/<id>/agent.log`.

To add Codex or Gemini, remove the `# ` in front of its four lines. The first agent is the default. With more than one, the New workspace page shows an **Agent** menu. A workspace keeps its agent for good: to use another agent, create another workspace.

A change applies the next time a workspace's agent starts: after **Reset conversation** or **Retry**, and in new workspaces.

## Repository settings

`repos/<repo>.toml` sets how isolated workspaces of one repository are made, where `<repo>` is the repository's folder name. Two repositories with the same folder name share it. Pulpo writes it the first time you create an isolated workspace there, with every setting commented out and set to what it guessed. Uncomment a setting to set it. Workspaces in the repo folder don't read it.

| Setting | Guessed from | Does |
| --- | --- | --- |
| `include` | Rails: `config/master.key`, `config/credentials/*.key` | More ignored files to copy, in `.gitignore` syntax. Adds to the `.env` files and `.worktreeinclude` |
| `ports` | Each `${VAR}` on the host side of a Compose `ports` entry | Port variables. Each workspace gets its own port for each |
| `images` | Compose services with `build` and no `image` | The project's images to reuse instead of building them again |
| `db` | The first MySQL, MariaDB, Postgres or PostGIS image | How to copy the project's database: `"mysql"`, `"postgres"`, or `""` for no copy |
| `db_service` | The service with that image | The Compose service that runs the database |
| `fresh` | Nothing | Runs when the project has no database to copy, after the containers start. Needs `db` and `db_service` |
| `setup` | Without Compose: install from the lockfiles (Bundler, then pnpm, yarn, bun or npm, then uv). Rails with an `app` service Compose builds: `bin/rails db:prepare` in a new `app` container | Runs at the end of the setup, in the workspace's folder |
| `teardown` | Nothing | Runs in the workspace's folder before it's deleted |
| `branch_prefix` | Nothing | Branches are `<branch_prefix>/<name>`. Empty: your user name, from git's `user.name`, else your `gh` login, else git's `github.user`, in lowercase |

A set value replaces the guess, and an empty value, `""` or `[]`, turns it off. Two settings are exceptions:

- `include` only adds files. To leave one out, add it with `!` in front, like `"!.env.local"`.
- An empty `branch_prefix` goes back to your user name.

```toml
ports = ["APP_PORT", "DB_PORT"]
setup = "npm ci && npm run build"
branch_prefix = "ada"
```

## .worktreeinclude

A file at the repository's root listing ignored files every isolated workspace gets, in `.gitignore` syntax. Pulpo reads it from the new workspace, or else from the project's folder. Every workspace also gets `.env` and `.env.*`, except `.env.example`, `.env.sample` and `.env.template`. Files already in the workspace are left alone.

```text
config/local.yml
certs/
!.env.local
```

## Environment variables

Pulpo sets these for the agent, the terminals, and the setup and teardown scripts of an isolated workspace. A workspace in the repo folder gets none of them.

| Variable | Value |
| --- | --- |
| `PULPO_PORT` | The first of the workspace's ten ports, from 30000 up |
| `PORT` | `PULPO_PORT`, when the project has no Compose file |
| Each variable in `ports` | The workspace's port for it, after its ten |
| `COMPOSE_PROJECT_NAME` | `<project>-<workspace>`, where `<project>` is `COMPOSE_PROJECT_NAME` in the project's `.env`, or else its folder name |
| `COMPOSE_FILE`, `COMPOSE_PATH_SEPARATOR` | The Compose files, plus the one Pulpo adds so git works in containers. Set only when Pulpo adds one |
| `PULPO_WORKSPACE_NAME` | The workspace's name |
| `PULPO_ROOT_PATH` | The project's folder |
| `PULPO_WORKSPACE_PATH` | The workspace's folder |

Every agent and terminal, in both kinds of workspace, also gets `TERM=xterm-256color`, `COLORTERM=truecolor` and `PULPO_TAB`, which Pulpo uses itself.

Pulpo reads these:

| Variable | Changes |
| --- | --- |
| `XDG_CONFIG_HOME` | Where the `pulpo/` settings are, instead of `~/.config` |
| `XDG_STATE_HOME` | Where the `pulpo/` state is, instead of `~/.local/state` |
| `SHELL` | The login shell whose `PATH` and variables agents, terminals and scripts get, and the shell new terminals run. `/bin/zsh` without it |
| `PULPO_SERVER_IDLE_SECS` | How many seconds the background server waits, with nothing left to run, before it exits. `60` without it |
| `PULPO_PR_POLL_SECS` | How many seconds between two checks of a workspace's pull request. `30` without it |

## Files Pulpo writes

| Path | Holds |
| --- | --- |
| `~/.config/pulpo/agents.toml` | The agents, written once if missing |
| `~/.config/pulpo/projects` | The projects you created workspaces in, most recent first |
| `~/.config/pulpo/repos/` | Repository settings, one file per repository |
| `~/.local/state/pulpo/workspaces.json` | The workspaces |
| `~/.local/state/pulpo/chats/<id>/` | Each workspace's chat: its agent and session, the messages, its notes, and the agent's `agent.log` |
| `~/.local/state/pulpo/pulls.json` | Pull request feedback already sent to agents, and which workspaces don't send it |
| `~/.local/state/pulpo/layout.json` | The window's layout: current workspace, panel, sidebar, folded projects |
| `~/.local/state/pulpo/logs/` | Workspace setup and removal logs |
| `~/.local/state/pulpo/server/` | The background server's socket, its `log`, and which terminals were open |
| `~/.local/state/pulpo/compose/` | The Compose files Pulpo adds to workspaces |
| `~/.pulpo/workspaces/<repo>/<name>` | The isolated workspaces. `XDG_*` variables don't move it |

A Pulpo started from a Pulpo terminal uses `server-nested/`, `chats-nested/`, `pulls-nested.json` and `layout-nested.json` instead.
