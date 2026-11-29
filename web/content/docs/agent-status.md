---
title: Know when an agent needs you
description: "See at a glance which agents are working and which wait for you, then go straight to the one that needs you."
section: Guides
order: 6
---

See at a glance which agents are working and which wait for you, then go straight to the one that needs you.

## Read the sidebar

Each workspace in the sidebar shows its agent's status as a dot on the right. Hover the dot to read it.

| Dot | Means |
| --- | --- |
| Blue, blinking | Working |
| Pink | Waiting for you: the agent asks your permission |
| Pink | To read: the agent finished, and you haven't opened its chat since |
| Red | The agent failed |
| None | Quiet, or starting |

While a workspace is being created, [set up](/docs/workspace-setup) or removed, a spinner takes the dot's place. A red warning sign means the setup or the removal failed: click it to read the log.

## Go to the one that needs you

Inside each project, the workspaces whose agent waits for you or has a turn to read come first, the latest on top. The others follow, newest first. Open a pink one, and it's to read no more.

Click a workspace to open it, or press :k[⌘1] to :k[⌘9] for the first to ninth in the sidebar. Hold :k[⌘] to see each one's number.

## Follow the agent you're in

Above the composer, a line says what the agent is doing and for how long, like "Editing files 12s" or "Running a command 3s". It reads "Waiting for you" when the agent asks your permission.

## Get notified

While Pulpo isn't the active window, macOS notifies you when an agent needs you. The text names your agent, like Claude:

| Notification | When |
| --- | --- |
| "Claude is waiting for your permission" | The agent asks your permission |
| "Claude finished" | The agent ended its turn |

The title is the workspace's name, and clicking it opens the workspace. Each workspace notifies at most once every 10 seconds. A workspace with a [pull request](/docs/follow-a-pull-request) also notifies when it's merged, approved, gets a failing check or a new comment.

Notifications need Pulpo installed as an app, with `make install` (see [Installation](/docs/installation)).

## Watch your terminals

In the Terminal tab, a terminal you're not looking at shows a spinner while its program prints. Once a long run of output stops, or the program rings the bell, a pink dot replaces it until you open that terminal.
