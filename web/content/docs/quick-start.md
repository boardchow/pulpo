---
title: Quick start
description: "In five minutes, you'll have two coding agents working on separate branches, and you'll send one of them a comment on its changes."
section: Get started
order: 3
---

In five minutes, you'll have two coding agents working on separate branches, and you'll send one of them a comment on its changes.

You need Pulpo [installed](/docs/installation), and a git repository with at least one commit.

::steps
1. **Open Pulpo.** Open it from Applications. With no workspace yet, it shows the New workspace page.

2. **Pick your repository.** Click it in the list of recent repositories, or click **Open folder…** and choose its folder. A check marks the one you picked. Once you create a workspace in it, your repository is a [project](/docs/projects-and-workspaces) and shows in that list from now on.

3. **Make an isolated workspace.** A workspace is one place for one agent. Turn on **Isolated**, so the agent works in its own copy of the repository, on its own branch. Type `add-tests` in **Name**, then click **Create**. The workspace shows in the sidebar, and its setup log runs where the chat will be: Pulpo makes a worktree on the branch `<you>/add-tests`, where `<you>` is your git user name in lowercase, with dashes for spaces, and copies files like `.env`. Once the log says `✓ Workspace add-tests is ready`, the chat opens.

4. **Give the agent a task.** Type a task in the field that says "Message Claude", like "Add tests for the login form", and press :k[⏎]. The agent replies in the chat, and a blue dot blinks by the workspace in the sidebar while it works.

5. **Make a second workspace.** Click **New workspace** at the top of the sidebar (:k[⌘N]), and repeat steps 2 to 4 with the name `update-readme` and another task. Two agents now work on two branches, each in its own folder.

6. **Switch between them.** Click a workspace in the sidebar, or press :k[⌘1] or :k[⌘2]. Hold :k[⌘] to see which number goes where: a workspace whose agent needs you moves to the top of its project, so the numbers can change.

7. **See who needs you.** When an agent asks for a permission or finishes, a pink dot shows by its workspace. If Pulpo isn't the active window, a notification says so too. Click the workspace: the chat shows the question or the answer, and the dot goes away once you've read or answered it.

8. **Comment on a change.** In the panel on the right, click the **Changes** tab (:k[⌘⇧C]). It shows every file the agent changed. Hover a line, click the **+** that shows, type a comment, and press :k[⏎]. The comment shows as a chip in the message field. Type a message if you want one, and press :k[⏎]: the agent gets your comment with the line it's about.

9. **Quit and come back.** Press :k[⌘Q], or close the window. The agents keep working. Open Pulpo again: your workspaces, chats and terminals are where you left them, with what the agents did meanwhile.
::

Next, see how to [work with an agent in the chat](/docs/chat-with-an-agent) and [review what an agent changed](/docs/review-changes).
