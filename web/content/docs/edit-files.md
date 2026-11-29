---
title: Find and edit files
description: "Find any file or line in a workspace, read it, and make a quick edit without leaving Pulpo."
section: Guides
order: 9
---

Find any file or line in a [workspace](/docs/projects-and-workspaces), read it, and make a quick edit without leaving Pulpo.

## Open the Files tab

Click **Files** at the top of the panel (:k[⌘⇧F]). The tab shows the workspace's folder as a tree, and the open file beside it. Files git ignores are dimmed, dotfiles are shown, and `.git` is hidden.

## Find a file

Type part of a file's name in the **Filter, or ? to search** field (:k[⌘P] from anywhere). The tree narrows to the best matches. :k[↑] and :k[↓] move the selection, and :k[⏎] opens the file. :k[esc] clears the field.

## Search inside files

Start the field with `?`, then type at least two characters, like `?login`. Pulpo lists each matching line, under its file. Click a line to open the file there.

The search is literal. Text in lowercase matches any case; type a capital letter to match case exactly. It skips files git ignores, binary files and files over 1 MB, and stops at 500 matches.

## Edit a file

Click a file in the tree, or press :k[⏎] on it, and edit it in place. A dot beside its name marks unsaved changes.

| To | Do |
| --- | --- |
| Save | :k[⌘S] |
| Find in the file | :k[⌘F] |
| Go back to the tree or the filter | :k[esc] |

When the agent changes the file you have open, Pulpo reloads it. If you have unsaved changes too, a **Changed on disk** bar asks: **Reload** takes the file on disk, **Keep** keeps your version. Opening another file with unsaved changes asks **Save changes to …?** first. Pulpo also asks before it quits with unsaved files.

Some files don't open: Pulpo shows **Binary file**, or **Too large to open** for files over 1 MB.

## Create, rename and delete

Right-click in the tree:

- **New file** or **New folder** makes one in the folder you clicked. A new file opens in the editor.
- **Rename** renames the file or folder.
- **Delete** moves it to the Trash, without asking. Restore it from the Trash if you need it back.

To see what the agent changed rather than the whole file, use the [Changes tab](/docs/review-changes).
