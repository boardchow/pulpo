---
title: What keeps running
description: "Agents, terminals and setups run in a background server, so they keep working when you quit Pulpo, and come back after a reboot."
section: Concepts
order: 15
---

Agents, terminals and setups run in a background server, so they keep working when you quit Pulpo, and come back after a reboot.

## The background server

Pulpo's window shows what a background server runs. Pulpo starts the server when you open it, if it isn't running yet. The server holds:

- Each workspace's [agent](/docs/agents) and its chat.
- Each workspace's terminals.
- The [setups](/docs/workspace-setup) of new workspaces.
- The watcher that checks each workspace's [pull request](/docs/follow-a-pull-request).

## When you quit

Press :k[⌘Q], or close the window: closing it quits Pulpo. The server keeps everything running, and agents keep working on their tasks. Open Pulpo again: each chat shows what its agent did meanwhile, and each terminal shows what's on its screen.

Edits you haven't saved in the [Files](/docs/edit-files) tab live in the window, not in the server. Pulpo asks before it quits with unsaved files.

## When you update

After you [update](/docs/installation#update) and open Pulpo again, the server switches to the new build in place. It waits until no agent is in the middle of a reply or waiting for a permission. Agents, chats and terminals keep running across the switch.

## After a reboot

A reboot stops the server. The next time you open Pulpo:

- Each chat comes back, and its agent picks its session back up if it can: see [Sessions](/docs/agents#sessions).
- Each terminal reopens as a fresh shell in its workspace's folder. Nothing runs again on its own, and what terminals printed before the reboot is gone.

## When the server stops on its own

The server exits a minute after it has nothing left to run: no window open, no terminal, no agent and no setup. Since each workspace's agent keeps running, it stays up for as long as you have workspaces. To stop it by hand, see [Troubleshooting](/docs/troubleshooting). Stopping it stops every agent and terminal.
