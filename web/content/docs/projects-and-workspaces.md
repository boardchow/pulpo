---
title: Projects and workspaces
description: "A project is a git repository you work on. A workspace is one place for one agent in it: its own copy on its own branch, or the project's own folder."
section: Concepts
order: 13
---

A project is a git repository you work on. A workspace is one place for one agent in it: its own copy on its own branch, or the project's own folder.

## Projects

A project is a git repository you've made a workspace in. The New workspace page lists the five you used last, the current workspace's first. **Open folder…** picks any other repository: it joins the list once you create a workspace in it. A repository needs at least one commit.

## Workspaces

A workspace holds one [agent](/docs/agents) and its chat, with the changes, files, notes and terminals beside it. When you create one, the **Isolated** switch, off by default, picks its kind.

### Isolated

An isolated workspace is a [git worktree](#workspaces-are-worktrees) in `~/.pulpo/workspaces/<repo>/<name>`, on its own branch, made from origin's default branch. It has its own:

| Its own | Means |
| --- | --- |
| Folder and branch | Agents never edit each other's files |
| Ports | Ten ports from 30000 up, the first in `PULPO_PORT`: see [Use the workspace's ports](/docs/docker#use-the-workspaces-ports) |
| Compose project | Containers, volumes and a copy of the database, with [Docker Compose](/docs/docker) |

Before the agent gets your first message, Pulpo [sets the workspace up](/docs/workspace-setup): it copies files like `.env`, starts its containers if the project uses Docker Compose, and runs your setup script.

### In the repo folder

With **Isolated** off, the workspace is the project's own folder, on whatever branch it has checked out. It's ready at once, with no ports and no containers of its own. Several workspaces can share the folder, so their agents edit the same files as each other and as you.

## Workspaces are worktrees

A worktree is a second checkout of the same repository. It shares the project's `.git`, so:

- A commit made in a workspace is in the project at once, on the workspace's branch.
- A branch can be checked out in one place only. Since the project has the default branch checked out, a workspace can't switch to it.
- Stashes are shared between the project and its workspaces.
- A worktree only has the files git tracks. Pulpo copies the ignored ones a workspace needs, like `.env`: see [Set up new workspaces automatically](/docs/workspace-setup).

Pulpo locks each worktree, so `git worktree prune` leaves it alone. Worktrees made outside Pulpo, by agents or by hand, don't show in the sidebar.

## The sidebar

The sidebar lists your workspaces in one group per project, sorted by name. Click a group's name to fold or unfold it.

Inside a group, workspaces whose agent [needs you](/docs/agent-status) come first, then the others, newest first.

Each row shows the workspace's kind, its name, its [pull request](/docs/follow-a-pull-request) if it has one, and its agent's status. Right-click a row to:

- **Rename** it. Only the name shown changes: its branch, folder and Compose project keep the first name.
- **Open in Finder** shows its folder.
- **Send pull request feedback to the agent** turns that on or off, when it has a pull request.
- **Delete** it: see [Finish a workspace](/docs/finish-a-workspace).
