---
title: Follow a pull request
description: "See where each workspace's pull request stands, and let its agent hear about new review comments and failing checks."
section: Guides
order: 8
---

See where each workspace's pull request stands, and let its agent hear about new review comments and failing checks.

Pulpo asks GitHub through `gh`, so install it and log in once:

```sh
gh auth login
```

Once a workspace's branch has a pull request, Pulpo finds it on its own. Workspaces in the repo folder are followed too.

## See where it stands

The workspace's row in the sidebar shows an icon for its pull request: open, draft, merged or closed. It's red when a check fails or changes are requested, green once approved, and purple once merged. Hover it for the details, like "#88 open, approved, checks failing, 2 unresolved comments".

The top row of the workspace shows the same: its number, like "#88", then "Approved · Checks failing · 2 unresolved".

To open the pull request on GitHub, click its number in the top row, or the GitHub button in the panel's header (:k[⌘⇧G]).

## Let the agent hear about feedback

When new feedback comes in, Pulpo sends it to the agent as a message in the chat:

- comments in review threads that aren't resolved
- reviews with a written comment
- comments on the pull request's conversation
- checks that start failing, once per check and commit, with the end of the failed log for GitHub Actions

The message ends with "Propose what to do about it, and don't push without asking me first." If the agent is busy, it waits its turn, like a message of yours.

Only feedback from the repository's owners, members and collaborators, and from bots, reaches the agent, so a stranger's comment can't give it orders. Your own comments are never sent: you can tell the agent yourself.

The first time Pulpo sees a pull request, what's already on it isn't sent. Only what comes in after is.

## Turn it off

Turn off **Watch PR** in the composer's footer, or right-click the workspace in the sidebar and clear **Send pull request feedback to the agent**. The sidebar icon, the top row and notifications keep updating. Feedback that comes in while it's off is never sent later.

## How often Pulpo checks

Pulpo checks every 30 seconds, then every 2 minutes once nothing has changed for 10 checks. It also checks as soon as the agent ends a turn. After a merge or close, it stops until the workspace's branch changes.
