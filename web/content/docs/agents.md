---
title: Agents
description: "Pulpo runs any coding agent that speaks the Agent Client Protocol, one per workspace, and keeps it running until you delete the workspace."
section: Concepts
order: 14
---

Pulpo runs any coding agent that speaks the Agent Client Protocol, one per workspace, and keeps it running until you delete the workspace.

## How Pulpo talks to agents

An agent is a program you give coding tasks to, like Claude, Codex or Gemini. Pulpo starts it in the [workspace](/docs/projects-and-workspaces)'s folder, with the workspace's environment, and talks to it over the Agent Client Protocol (ACP). That's how the [chat](/docs/chat-with-an-agent) shows the agent's replies, the tools it runs and the permissions it asks for.

## agents.toml

`~/.config/pulpo/agents.toml` lists the agents Pulpo can run. Pulpo writes it on first launch, with Claude turned on, and Codex and Gemini as examples commented out. To turn one on, remove the `#` in front of its lines:

```toml
[[agent]]
name = "Codex"
command = "npx"
args = ["-y", "@agentclientprotocol/codex-acp"]
```

The first agent in the file is the default. With more than one, the New workspace page shows a picker. For every field, see [Configuration](/docs/configuration#agentstoml).

Pulpo reads the file each time it starts an agent, so a change applies to the next workspace you create, after **Reset conversation**, or when you click **Retry** on an agent that failed.

## One agent per workspace

A workspace keeps its agent for its whole life. To give a task to another agent, create another workspace.

The agent keeps running for as long as the workspace exists, even when Pulpo is closed: see [What keeps running](/docs/terminals). Deleting the workspace stops it.

## Sessions

Pulpo keeps each chat's messages itself. When the agent starts again, after a reboot for example, Pulpo picks its session back up:

- If the agent can resume or load a session, the chat goes on where it was.
- If it can't, the chat shows its history read-only, with "This session can't be continued here." Click **Continue in a new session** to go on with a fresh session.

The **Reset conversation** button in the top row starts the agent over on a new session, without the messages so far.
