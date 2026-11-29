---
title: Introduction
description: "Pulpo is a Mac app that runs several coding agents side by side, each in its own workspace, with a chat and its changes, files and terminals beside it."
section: Get started
order: 1
---

Pulpo is a Mac app that runs several coding agents side by side, each in its own [workspace](/docs/projects-and-workspaces), with a chat and its changes, files and terminals beside it.

## Who it's for

Developers who give coding agents more than one task at a time. Pulpo runs any [agent](/docs/agents) that speaks the Agent Client Protocol, like Claude, Codex or Gemini.

## Why not tmux and worktrees by hand

| To | With tmux | With Pulpo |
| --- | --- | --- |
| Start a task | Make a worktree, copy `.env`, open a pane | Pick the repository, turn on **Isolated**, type a name |
| Run the app in each task | Change ports by hand | Each isolated workspace gets its own ports and Compose containers |
| See who needs you | Check every pane | A pink dot and a notification |
| Review the work | Run `git diff`, paste lines into the prompt | Comment on the diff, and it goes with your next message |
| Answer pull request feedback | Copy it into the prompt | It reaches the agent on its own |
| Quit or restart | Start every session again | Agents keep running, and chats come back after a reboot |

Pulpo never commits, pushes or merges: your agents, or you, do that.
