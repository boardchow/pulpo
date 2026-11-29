---
title: Keyboard shortcuts
description: "Every keyboard shortcut and mouse action in Pulpo, by where you are."
section: Reference
order: 16
---

Every keyboard shortcut and mouse action in Pulpo, by where you are. Every button with a shortcut also shows it in its tooltip.

## Anywhere

| Keys | Does |
| --- | --- |
| :k[⌘N] | New workspace |
| :k[⌘⇧↓], :k[⌘⇧↑] | Next, previous workspace in the sidebar. Wraps around |
| :k[⌘1] to :k[⌘9] | The first to ninth workspace in the sidebar, folded projects included |
| :k[⌘L] | Focus the composer |
| :k[⌘K] | Command palette |
| :k[⌘T] | New terminal, in the Terminal tab |
| :k[⌘W] | Close the focused terminal. The workspace's first terminal stays, and the window never closes |
| :k[⌘⇧C] | Show the Changes tab |
| :k[⌘⇧F] | Show the Files tab |
| :k[⌘P] | Find a file: the Files tab, with its filter focused |
| :k[⌘⇧N] | Show the Notes tab, in the **Add a note** field |
| :k[⌘⇧T] | Show the Terminal tab |
| :k[⌘.] | Show or hide the panel |
| :k[⌘⇧E] | Expand the panel over the chat, or restore it |
| :k[⌘⇧B] | Show or hide the changed files tree in the Changes tab |
| :k[⌘B] | Show or hide the sidebar |
| :k[⌘⇧G] | Open the workspace's pull request, when it's open or a draft |
| :k[⌘⇧L] | Show or hide the setup log of an isolated workspace |
| :k[⌘Q] | Quit. Agents and terminals keep running |

## New workspace page

| Keys | Does |
| --- | --- |
| :k[⏎] | Create the workspace |
| :k[esc] | Leave the page, when you have a workspace to go back to |

## Composer

| Keys | Does |
| --- | --- |
| :k[⏎] | Send the message. While the agent works, it's queued |
| :k[⇧⏎] | New line |
| :k[↑], :k[↓] | Move in the list of `/` commands or `@` files |
| :k[esc] | Close that list. Without one, stop the agent's turn |

## Changes

| Keys | Does |
| --- | --- |
| :k[⏎] in the changed files tree | Go to the file's diff, at its first line |
| :k[esc] in the diff | Go back to the tree, when it's shown |
| :k[⏎] in the diff | Comment on the selected lines |
| :k[⏎] in a comment | Save the comment |
| :k[esc] in a comment | Drop it |

## Files

| Keys | Does |
| --- | --- |
| :k[↑], :k[↓] in the filter | Move the selection in the tree |
| :k[⏎] in the filter | Open the selected file |
| :k[esc] in the filter | Clear it |
| :k[⏎] in the tree | Open the file, or fold and unfold the folder |
| :k[⌘S] | Save the open file |
| :k[⌘F] | Find in the open file |
| :k[esc] in the editor | Go back to the tree, or to the filter if you came from it |

## Notes

| Keys | Does |
| --- | --- |
| :k[⏎] in **Add a note** | Add the note at the top |
| :k[⏎] in a note you edit | Save it. An emptied note is deleted |
| :k[esc] in a note you edit | Cancel the edit |

## Terminal

Every key goes to the program, except these:

| Keys | Does |
| --- | --- |
| :k[⌘C] | Copy the selection |
| :k[⌘V] | Paste |
| Other :k[⌘] shortcuts | Run Pulpo's shortcut. They never reach the program |

:k[tab] and :k[⇧tab] go to the program. :k[⌥] is Meta.

| Mouse | Does |
| --- | --- |
| Drag | Select text |
| Double click | Select a word |
| Triple click | Select a line |
| :k[⌘]-click a link | Open it in your browser |
| Wheel | Scroll the history |

A program that uses the mouse gets the clicks and the wheel itself; hold :k[⇧] to click and drag in Pulpo anyway. A full-screen program, like an editor, gets the wheel as arrow keys.

## Menus and command palette

The menu bar has every command above that works anywhere:

| Menu | Commands |
| --- | --- |
| Pulpo | Quit |
| Workspace | New workspace, Next workspace, Previous workspace, New terminal, Close terminal |
| View | Changes, Files, Find a file, Notes, Terminal, Show or hide the sidebar, Show or hide the panel, Expand the panel, Show or hide the changed files, Open the pull request, Setup log, Composer |

The command palette (:k[⌘K]) lists the Workspace and View commands. Type to filter them, then press :k[⏎] to run one.
