---
title: Set up new workspaces automatically
description: "Make every new isolated workspace ready to run: copy the ignored files it needs, and run your own setup commands."
section: Guides
order: 11
---

A [workspace](/docs/projects-and-workspaces) in the repo folder needs no setup.

## Copy ignored files

A worktree only has the files git tracks. Pulpo also copies the project's `.env` and `.env.*` files, except `.env.example`, `.env.sample` and `.env.template`. In a Rails app, it also copies `config/master.key` and `config/credentials/*.key`.

To copy more, list them in a `.worktreeinclude` file at the repository's root, in `.gitignore` syntax:

```text
config/local.yml
certs/
!.env.local
```

A line starting with `!` leaves a file out. Only ignored files are copied. The copies are APFS clones: instant, and free of disk space until they change.

## Run a setup script

The first time you create an isolated workspace in a repository, Pulpo writes `~/.config/pulpo/repos/<repo>.toml`, with every setting commented out and set to what it guessed. Uncomment `setup` and give it your command:

```toml
setup = "npm ci && npm run build"
```

The setup script runs in the workspace's folder, at the end of the setup, after the [containers](/docs/docker) start. It has the [workspace's variables](/docs/docker#use-the-workspaces-ports). Until you set it, Pulpo guesses one:

- Without a Compose file, it installs dependencies from the lockfiles it finds: Bundler, then pnpm, yarn, bun or npm, then uv.
- In a Rails app with an `app` service that Compose builds, it runs `bin/rails db:prepare` in a new `app` container.

When the setup is done, Pulpo puts back the tracked files it changed, such as a schema dump, so they don't show in Changes.

`teardown` runs before a workspace is deleted, and `fresh` when the project has no database to copy. See [every setting](/docs/configuration#repository-settings).

## Watch the setup log

While a workspace is set up, its setup log shows in place of the chat: each step as it runs, then `✓ Workspace … is ready` and its ports. The agent starts meanwhile, and the chat replaces the log once both are ready. Quitting Pulpo doesn't stop the setup.

Later, open the log again with the **Setup log** tab at the top of the workspace (:k[⌘⇧L]).

## When setup fails

The sidebar shows **Setup failed: click for the log**, and the log ends with what went wrong. A container that stops at boot fails the setup too, with its last logs. The agent is stopped. To fix it:

::steps
1. Read the end of the log, in the workspace or in `~/.local/state/pulpo/logs/`.
2. Fix the cause, for example the `setup` command in `repos/<repo>.toml`.
3. Delete the workspace from the sidebar and create it again.
::
