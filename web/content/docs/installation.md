---
title: Installation
description: "Build Pulpo from source and open it from Applications, ready to run its first agent."
section: Get started
order: 2
---

Build Pulpo from source and open it from Applications, ready to run its first agent.

## Requirements

- macOS 15 or later.
- git and the Xcode Command Line Tools (`xcode-select --install`).
- Rust 1.92 or later, to build Pulpo.
- Node, for the default agent: Pulpo runs Claude's ACP adapter with `npx`.

Optional:

- `gh`, logged in, to see each workspace's [pull request](/docs/follow-a-pull-request) and send its feedback to the agent.
- Docker with `docker compose`, for repositories with a Compose file: see [Run your app in each workspace](/docs/docker).

Pulpo finds these tools on the `PATH` of your login shell.

## Coming from the terminal app

If you used Pulpo's terminal app, uninstall it first: run `pulpo uninstall` in a terminal. It asks before changing anything, then deletes its workspaces, its hooks and the `pulpo` command.

::careful
Never run the terminal app's `pulpo uninstall` once the Mac app has workspaces: both use the same folders, so it would delete the app's workspaces too.
::

## From source

```sh
git clone https://github.com/boardchow/pulpo
cd pulpo
make install
```

`make install` builds `Pulpo.app` and puts it in `/Applications`. Then open Pulpo from Applications, Launchpad or Spotlight.

## First launch

Pulpo opens on the New workspace page. It also writes `~/.config/pulpo/agents.toml`, which lists the agents it can run, with Claude turned on. The first time a workspace starts Claude, `npx` downloads its adapter. The adapter uses your Claude Code login, so sign in to Claude Code on this Mac first.

To run another agent, like Codex or Gemini, see [Agents](/docs/agents) and [Configuration](/docs/configuration#agentstoml). To make your first workspaces, follow the [Quick start](/docs/quick-start).

## Update

In your clone, pull and build again:

```sh
git pull
make install
```

Then quit Pulpo and open it again. Your agents, chats and terminals keep running: Pulpo's [background server](/docs/terminals) switches to the new build once no agent is in the middle of a reply or waiting for a permission.

## Uninstall

Pulpo has no uninstall command. To remove it by hand:

::steps
1. Delete each workspace: right-click it in the sidebar, then click **Delete**. Pulpo removes its worktree, its containers and its untouched branch.

2. Quit Pulpo. Its background server exits about a minute later, once nothing runs. To stop it at once, see [Troubleshooting](/docs/troubleshooting).

3. Delete `/Applications/Pulpo.app`, and the folders Pulpo writes: `~/.config/pulpo`, `~/.local/state/pulpo` and `~/.pulpo`.
::

`~/.config` and `~/.local/state` follow `XDG_CONFIG_HOME` and `XDG_STATE_HOME` if you set them.

::careful
Deleting a workspace deletes everything in it that wasn't committed. The Delete dialog lists the uncommitted changes you'd lose. Commits stay on their branches in your repository.
::
