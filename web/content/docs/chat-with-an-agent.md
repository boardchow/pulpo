---
title: Work with an agent in the chat
description: "Give an agent its task, answer its questions and steer it while it works, all from the workspace's chat."
section: Guides
order: 5
---

Give an agent its task, answer its questions and steer it while it works, all from the workspace's chat.

## Write a prompt

Type in the composer at the bottom of the chat (:k[⌘L]) and press :k[⏎] to send. :k[⇧⏎] starts a new line.

- Type `/` at the start to pick one of the agent's commands.
- Type `@` to attach a file of the workspace: type part of its path and pick it.
- Paste or drop an image: PNG, JPEG, GIF or WebP, up to 5 MB.

## Follow the work

Each tool call shows as a card: click it to see its output, like a diff or a command's result. The agent's plan shows as a checklist that updates as it goes. Above the composer, a line says what the agent is doing and for how long, like "Editing files 12s".

When the agent asks permission, the chat shows its options as buttons: click one.

A shell code block in a reply has a **Run in terminal** button. It runs the command in the workspace's last terminal, or in a new one when that terminal is busy, and opens the Terminal tab.

## Steer it

A message you send while the agent works is marked "Queued" and goes once the agent is done. Hover it to **Send now**, **Edit** or **Remove** it. An agent that can, like Claude, takes a message sent now into the work it's doing; another stops its turn and answers it next. To stop the agent's turn, click **Stop** or press :k[esc].

When the agent offers them, the composer's footer has pickers for its model, effort and mode, and a ring that shows how full its context is. "2 in background" lists the tasks the agent runs in the background.

## Keep ideas as notes

Open the Notes tab (:k[⌘⇧N]), type an idea, with images if you like, and press :k[⏎]. When you're ready, hover the note and click **Add to prompt**: it goes out with your next message and leaves the list. [Comments on the changes](/docs/review-changes) go out the same way. To give an idea its own agent, click **New workspace** on the note: once the new workspace is set up, the note waits in its prompt.

## Start over

Click the **Reset conversation** button, the round arrow at the top right, then **Reset**. The agent starts a new session, without the messages so far.

## When the agent stops answering

If the agent fails, the chat shows the error in red: click **Retry**, or **Continue in a new session**. If the agent can't pick its session back up, for example after your Mac restarts, the chat shows its history read-only: click **Continue in a new session**.
