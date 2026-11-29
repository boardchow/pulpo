---
title: Finish a workspace
description: "Ship what an agent made, then delete its workspace along with its containers and folder."
section: Guides
order: 12
---

Ship what an agent made, then delete its [workspace](/docs/projects-and-workspaces) along with its containers and folder.

## Commit and push

Pulpo doesn't run git for you. Ask the agent in the chat to commit and push, or run this in the workspace's terminal (:k[⌘T]):

```sh
git add -A
git commit -m "Fix the login check"
git push -u origin HEAD
```

## Open a pull request

Ask the agent, or run `gh pr create` in the terminal. Pulpo then shows the pull request on the workspace and sends its review comments and failing checks to the agent. See [Follow a pull request](/docs/follow-a-pull-request).

## Merge without a pull request

The project's folder has the default branch checked out, so an isolated workspace can't switch to it. Merge from the project's folder instead. In the workspace's terminal, run:

```sh
git -C "$PULPO_ROOT_PATH" merge "$(git branch --show-current)"
```

This merges the workspace's branch into the branch checked out in the project's folder.

## Delete the workspace

::steps
1. Right-click the workspace in the sidebar and choose **Delete**.
2. Read what the dialog says you'd lose: uncommitted changes, commits on no branch, a file with unsaved changes in the Files tab. It also says whether the branch is kept.
3. Click **Delete**. The workspace shows **Removing** in the sidebar, then leaves it.
::

Deleting ends the workspace's chat and closes its terminals. What else goes depends on the kind of workspace:

| Kind | Removed | Kept |
| --- | --- | --- |
| Isolated | Your `teardown` script runs first, if you set one. Then its containers, volumes and images, and its folder | Its branch, unless it never moved from where Pulpo made it |
| In the repo folder | Nothing else | The project's folder, untouched |

Since the branch stays once it has commits, you can still push it or open a pull request after deleting the workspace.

::careful
Deleting an isolated workspace removes everything in its folder that wasn't committed.
::

## When removal fails

The sidebar shows **Removal failed: click for the log**. The log, also in `~/.local/state/pulpo/logs/`, ends with what went wrong and `Stopped before deleting anything that was left (see above).` Fix the cause, then delete the workspace again to run the removal again.
