---
title: Run agents on separate branches
description: "Give each agent its own workspace, so several tasks move forward at once and none touches another's files."
section: Guides
order: 4
---

Give each agent its own [workspace](/docs/projects-and-workspaces), so several tasks move forward at once and none touches another's files.

## Create a workspace

::steps
1. Click **New workspace** at the top of the sidebar (:k[⌘N]). The New workspace page lists your recent repositories.
2. Click a repository, or click **Open folder…** to pick another one on your Mac.
3. Turn on **Isolated** to give the agent its own branch, then type a name like `fix-login`.
4. If you set up several [agents](/docs/agents), pick one in **Agent**.
5. Click **Create** (:k[⏎]). The new workspace appears in the sidebar and opens.
::

A workspace keeps its agent for life: for another agent, create another workspace.

## Pick the kind of workspace

| Kind | What it is | Use it when |
| --- | --- | --- |
| Isolated (switch on) | A git worktree on its own branch, with its own ports and [setup](/docs/workspace-setup) | Several agents work on the same repository at once |
| In the repo folder (switch off) | The repository's own folder, on the branch it's on | You work alone in it, or want to ask something without a new branch |

Several workspaces can share the repository's folder, but their agents then edit the same files.

## Name the branch

An isolated workspace starts from origin's default branch, fetched first. Its branch is `<you>/<name>`, like `riley/fix-login`, where `<you>` is your git user name in lowercase, with dashes for spaces. To change the `<you>` part for a repository, set `branch_prefix` in its [repository settings](/docs/configuration#repository-settings).

To use a branch name of your own, type it in **Branch**. If a branch of that name already has commits of its own, Pulpo refuses: pick another name.

## Watch it start

A workspace in the repo folder is ready at once. An isolated one shows its setup log in place of the chat while Pulpo makes the worktree and runs your setup, then the chat once the agent has started. Then [give the agent its task](/docs/chat-with-an-agent).

## Move between workspaces

Click a workspace in the sidebar to open it, or use the keys:

| To | Press |
| --- | --- |
| Open the first to ninth workspace in the sidebar | :k[⌘1] to :k[⌘9] |
| Open the next or previous workspace | :k[⌘⇧↓] or :k[⌘⇧↑] |

Hold :k[⌘] to see each workspace's number in the sidebar.

## Rename a workspace

Right-click it in the sidebar and choose **Rename**. Only the name shown changes: its branch and folder keep the first name.
