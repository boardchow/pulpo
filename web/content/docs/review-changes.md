---
title: Review what an agent changed
description: "Read every change an agent made, comment on the lines you want done differently, and send your comments to the agent with your next message."
section: Guides
order: 7
---

Read every change an agent made, comment on the lines you want done differently, and send your comments to the agent with your next message.

## Open the changes

Click **Changes** in the panel beside the chat (:k[⌘⇧C]). The tab's counter says how many files changed.

The Changes tab shows everything the workspace's branch changed since it left origin's default branch, committed or not, new files included. In a workspace on the default branch itself, it shows only what isn't committed yet. It updates as the agent works.

To jump to a file, click **Show changed files** in the panel's header (:k[⌘⇧B]) and click the file in the tree. To give the diff the whole window, click **Expand** (:k[⌘⇧E]): the tree then always shows. Press :k[⌘⇧E] again to restore it.

## Comment on a line

::steps
1. Hover a line in the diff and click the **+** that shows. To comment on several lines, drag across them.
2. Type your comment and press :k[⏎]. The comment is saved and the cursor moves to the composer. Press :k[esc] to drop it instead.
::

The comment shows under its lines, labelled like "Lines 12–14 · Added to prompt", and as a card in the composer. Hover a comment to **Edit** or **Delete** it. Removing its card from the composer deletes it too.

When the agent edits the file again, a comment moves with its lines. If its lines are gone, it reads "Outdated" and quotes the code it was about.

## Send your comments to the agent

Type what you want, like `Fix these`, and press :k[⏎]. Your comments go first, each with its file, its lines and the code they quote, then your text. You can also send the comments alone. Once sent, they leave the changes.

Comments are kept when you quit Pulpo, and are lost if its background server stops. See [what keeps running](/docs/terminals).

## Look at one commit

When the branch has commits, show the file tree (:k[⌘⇧B]): the **Commits** section under it lists each one, with its subject, short hash, author and age. Click a commit to see only its diff, without comments. Click **All changes** to go back.

To fix a line yourself, [edit the file](/docs/edit-files). To commit, ask the agent or use a terminal: see [Finish a workspace](/docs/finish-a-workspace).
