---
title: Troubleshooting
description: "What a problem or message means, and how to fix it."
section: Reference
order: 18
---

What a problem or message means, and how to fix it. Messages are grouped by what you were doing.

## Connecting to the server

Pulpo's window talks to a background server that runs your agents, terminals and setup scripts. See [what keeps running](/docs/terminals).

| Message or problem | Fix |
| --- | --- |
| *Connecting…* in the top row | The app can't reach the server, and tries again every second. If it stays, read the [server log](#logs) |
| *Not connected to the server yet.* | Same as above: wait for the server, then try again |
| *the server can't listen on … the state folder is too long*, in the server log | Set `XDG_STATE_HOME` to a shorter folder |
| *Pulpo was updated: restart the app to use the new version.* | The server runs a newer build than this window. Quit Pulpo and open it again |
| *Another Pulpo build is running the server. Quit it to use this one.* | Another copy of Pulpo, like one built from a checkout, owns the server. Quit it, then open this one again |
| *The Pulpo app server is already running this build or newer.* | You opened an older build than the server's. Open the newer one |
| *The terminal isn't reading its input: what you typed or pasted was dropped.* | The program in the terminal is stuck. Stop it with :k[⌃c], or close the terminal (:k[⌘W]) |
| *could not start a terminal: …* | Read the reason after the colon. *the workspace is being deleted* means the workspace is going away |

## Creating a workspace

| Message | Fix |
| --- | --- |
| *Pick a repository.* | Pick one in the list, or click **Open folder…** |
| *Name the workspace.*, *Name the workspace with at least one letter or digit.* | Type a name with a letter or a digit |
| *the repository has no commit yet: make one first* | Make a first commit in the project |
| *… already exists* | A folder is left in `~/.pulpo/workspaces/<repo>/` from an earlier workspace. Pick another name, or run `git worktree list` in the project, then `git worktree remove --force --force <path>` |
| *… isn't a valid branch name* | Fix the branch you typed |
| *branch … exists already, with commits of its own: pick another name* | A deleted workspace left its branch, or the name is taken. Pick another name or branch, or delete the branch |
| *git worktree add failed: …* | Read git's reason after the colon, for example a failing hook |
| *no free ports from 30000 up* | Delete workspaces you no longer need |
| *Creating the workspace stopped unexpectedly.* | Try again. If it happens again, read the [server log](#logs) |
| *✗ The server stopped while it created this workspace: delete it and create it again.* | Do that: delete it from the sidebar and create it again |
| *… workspaces.json can't be read: fix or remove it* | The list of workspaces is damaged. Fix the JSON. Removing the file makes Pulpo forget every workspace, though their folders stay |

## Setting a workspace up

When setup fails, the sidebar shows *Setup failed: click for the log*, and the agent is stopped. Fix the cause, then delete the workspace and create it again. See [When setup fails](/docs/workspace-setup#when-setup-fails).

Lines of the setup log that start with `!` are warnings. The setup goes on.

| Line | Means |
| --- | --- |
| *couldn't fetch origin (…): starting from origin/… as last fetched* | The workspace starts from origin's default branch as last fetched. Check your network or credentials |
| *origin's default branch isn't known (git remote set-head origin --auto)* | Run `git remote set-head origin --auto` in the project. Until then, workspaces start from the project's last commit |
| *origin/… was never fetched: starting from main's last commit* | Run `git fetch origin` in the project |
| *a volume has a fixed name*, *has a fixed container name*, *publishes fixed port* | Two workspaces can't both run it. See [what can't be isolated](/docs/docker#fix-what-cant-be-isolated) |
| *git won't work in its containers: …* | `docker compose config` failed, so Pulpo couldn't add the project's `.git` to the containers. Run it in the project to see why |
| *the Makefile names compose files with -f* | Those `make` commands skip the Compose file Pulpo adds, so git doesn't work in their containers |
| *some submodules could not be fetched* | Run `git submodule update --init --recursive` in the workspace's terminal |
| *couldn't copy …* | That ignored file wasn't copied. Copy it by hand if the workspace needs it |
| *the include patterns don't parse* | Fix `include` in the [repository settings](/docs/configuration#repository-settings) or `.worktreeinclude` |
| *git worktree add: …* | The worktree was made, but a git hook failed. Read git's reason |

These end the setup with a failure:

| Line | Fix |
| --- | --- |
| *… stopped*, then its last 20 log lines | A container exited or keeps restarting. Fix the cause shown in its logs |
| *✗ the volume … is shared with main: nothing was copied* | The database volume has a fixed `name` or is `external`. Remove that from the Compose file, or set `db = ""` |
| *the workspace's database has no volume at …* | The workspace's database service has no volume where the project's has one. Make them match, or set `db = ""` |

## Agents

A chat whose agent fails shows the error in red with **Retry**, and the last lines of the agent's log.

| Message or problem | Fix |
| --- | --- |
| *agents.toml lists no agent* | Add an `[[agent]]` to [agents.toml](/docs/configuration#agentstoml), or delete the file so Pulpo writes the default again, then click **Retry** |
| *no agent named … in …* | The workspace's agent was renamed or removed from `agents.toml`. Put it back, then click **Retry** |
| *… agents.toml can't be read: fix or remove it* | Fix the TOML error it names, or delete the file, then click **Retry** |
| *… could not start: …* | The agent's `command` isn't on your login shell's `PATH`. Install it, or give its full path |
| *the agent exited* | The agent quit without saying why. Read its `agent.log` |
| The default agent fails at once | It runs through Node's `npx`. Check that `npx` works in a new terminal, then click **Retry** |
| *This session can't be continued here.* | The agent can't resume this session. Click **Continue in a new session** |
| *Not sent: the agent stopped before it could answer.* | Send the message again |
| *Image too large: 5 MB at most.* | Send a smaller image |
| *The notes can't be saved: …*, *The notes can't be read: …* | Read the reason. The notes are in the workspace's chat folder |

## Pull requests

| Problem | Fix |
| --- | --- |
| No pull request shows on a workspace | Pulpo needs `gh`, on your login shell's `PATH` and logged in: run `gh auth status`. The workspace must be on a branch. Pulpo checks every 30 seconds, less often when nothing changes. Errors go to the [server log](#logs), as *the pull request of workspace …* |
| A merged or closed pull request doesn't update | Pulpo stops checking it until the workspace's branch changes |
| Comments don't reach the agent | **Watch PR** is off, or the comment came from someone who isn't a bot or an owner, member or collaborator of the repository. Your own comments are never sent, nor what was already on the pull request when Pulpo first saw it. See [Follow a pull request](/docs/follow-a-pull-request) |

## Files

| Message | Fix |
| --- | --- |
| *Binary file*, *Too large to open (…)* | Pulpo only opens text files up to 1 MB. Open it in another app with **Open in Finder** |
| *Couldn't move to the Trash* | Read the reason, then delete the file in the Finder |

## Deleting a workspace

| Message | Fix |
| --- | --- |
| *Workspace … is still being created: wait for it to finish.* | Wait for the worktree to be made, then delete it again |
| *Removal failed: click for the log* | The log ends with what went wrong and *Stopped before deleting anything that was left (see above).* Fix the cause, then delete the workspace again |
| *Not removing …: not a workspace's folder* | Pulpo only removes folders it made in `~/.pulpo/workspaces/`. Remove the folder yourself |

## Logs

| Log | Path |
| --- | --- |
| Server | `~/.local/state/pulpo/server/log` |
| An agent's errors, emptied each time it starts | `~/.local/state/pulpo/chats/<id>/agent.log` |
| Workspace setup | `~/.local/state/pulpo/logs/setup-<project>.log` |
| Workspace removal | `~/.local/state/pulpo/logs/remove-<project>.log` |

`<id>` is the workspace's number, and `<project>` its Compose project name, like `shop-fix-login`.

## Stop the server

The server stops on its own a minute after it has nothing left to run. Since each workspace's agent keeps running, it stays while you have workspaces. To stop it anyway, which stops every agent and terminal:

::steps
1. Find its pid on the last `server started, pid` or `server upgraded, pid` line of its log.
2. Stop it with `kill` and that pid.
3. Check that none is left: `pgrep -fl 'pulpo serve'` prints nothing.
::

```sh
grep -E 'server (started|upgraded), pid' ~/.local/state/pulpo/server/log | tail -1
```

Replace `<pid>` with the number that line shows:

```sh
kill <pid>
```

Opening Pulpo starts a new server. Chats reattach to their agents' sessions, and terminals reopen as new shells in their workspace's folder.
