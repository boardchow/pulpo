# Keyboard Files and Changes, readable search results

## Why

The owner works in Pulpo with the keyboard and reads search results the way Claude Code desktop shows them. Today the Files tab only opens the first filter match on Enter, its `?` results are a plain list, and the Changes tab needs the mouse for everything except scrolling. This change makes both tabs usable from the keyboard and makes search results readable at a glance.

## Goals

Files tab (`files_view.rs`, `files.rs`):

1. A clear (×) button at the right of the "Filter, or ? to search" field while it has text; the ⌘P hint shows only while it is empty.
2. With focus in the field, Up and Down move a selection through the tree, the filtered tree or the search results; the field keeps focus and its text cursor. Enter on a file opens it and focuses the editor; Enter on a folder expands or folds it; Enter on a search hit opens it and focuses the editor. Esc in the editor goes back to the field with the same row still selected. Esc in the field still clears it.
3. Filter results mark the matched characters in file names, from nucleo's indices.
4. `?` results look like Claude Code's: a count line ("12 matches", "1 match", "500+ matches" at the cap), a header per file (file icon, name, its folder muted after the name), hit rows of `<line number, muted> <text>` with the match on a highlight background and the text cut around the match with an ellipsis so the match stays visible, at most 5 hits per file followed by a muted "More matches in this file.", the selected hit outlined in the accent. Enter or a click opens the file at that line with the match selected.

Changes tab (`changes_view.rs`, the vendored kit diff):

5. In the changed files tree, Up and Down move the selection and scroll the diff to that file; Enter moves focus into the diff with the line cursor on that file's first line; Esc in the diff goes back to the tree while the tree is shown.
6. In the diff, Up and Down move a one-line cursor through every drawn line in order (deleted and added, into the next or previous file); Shift+Up/Down extends a line selection inside the file; Enter on the selection opens a comment on those lines through the existing comment flow. The cursor and the selection use the kit's existing selected-lines look.

## Non-goals

- No new shortcuts beyond these keys, no Left/Right folder keys from the field, no type-ahead in the trees.
- No per-language file icons: every file header uses the same File icon as the tree.
- No change to how comments save (Enter saves, focus then goes to the composer as today) or to the mouse flows.

## Anti-goals

- The field must never lose focus or text when the selection moves.
- Esc must still close the editor's find bar and drop a comment draft before it does anything else.
- No second highlight color per feature: one match background serves filter and search.
- The owner's visual rules: one 13px text size, code at the theme's mono size, 16px icons, Pulpo Dark colors, no animations, pointer on clickable rows, no tooltip on the field.

## Owner's decisions (2026-11-27)

- Enter opens a comment on keyboard-selected diff lines.
- The diff cursor walks every drawn line, both sides, across files.
- Opening a search hit selects the matched text, not the whole line.

## Approaches

The how was left to the builder; these were weighed:

- **Line cursor in the vendored kit diff (chosen).** `vendor/gpui-component` is already a local patch of gpui-kit's components. Its `DiffState` owns the display rows, the selection, the fold expansion and the scroll, and already has Shift+Up/Down selection (`keyboard_select`) limited to one side of one file. Stepping through display rows there is a small change next to the code that knows the rows.
- **Line cursor in `ChangesView` on public API.** It would have to rebuild the drawn line order from `DiffFile` without access to folds and rows, and fight the kit's own Up/Down scroll bindings. More code, wrong place.
- **Focus the kit tree instead of driving it from the field (Files tab).** The kit tree already handles Up/Down/Enter when focused, but the owner wants to keep typing in the field. Rejected for the Files tab; used as is for the Changes tree, which has no field.

## Design

### Keys

New actions in `keys.rs`, bound after the kit's so they win at the same depth:

- `up`, `down` → `SelectPrevious`, `SelectNext` in `FilesFilter > Input` (the field's wrapper sets `FilesFilter`).
- `enter` → `FocusDiff` in `ChangesTree > Tree`.
- `escape` → `FocusTree` in `Changes > Diff`. A draft's textarea is a deeper `Input`, so its Escape still wins.

Enter in the field keeps using the input's `PressEnter` event. Esc in the Files editor uses the kit `Escape` action, which the editor propagates when it has nothing to dismiss; the editor's wrapper catches it and focuses the field.

### Files tab

- Tree selection lives in the `TreeState` selected index, as today; results selection is an index into the shown hits. A new filter result selects the row of the best match (`matches[0]`, which the tree may list lower than A to Z order puts it), so Enter still opens the top match; new search results select the first hit. Up/Down stop at the ends (the kit tree wraps; the field does not).
- (Builder's call) `files::grep` keeps at most 5 hits per file and goes on to the next file, so one busy file can't fill the list; it still counts every match, up to 500, for the count line. "More matches in this file." is a plain muted row the selection skips, like Claude's; a longer query or ⌘F in the file reaches the rest.
- Enter on a folder in the plain tree toggles `Folder.expanded` (and loads it) and rebuilds, the same as a click. In the filtered tree it flips that item's expanded state and rebuilds the rows from the roots.
- Opening from the keyboard carries a "focus the editor" flag through the async open; the click path does not change focus.
- The selected row scrolls into view: `TreeState::scroll_to_item` for trees, a `ScrollHandle` on the results list.
- `files::filter` returns each path with its matched char indices; the row maps them onto the file name (the tail of the path) and draws them with `StyledText` on the match background.
- `files::grep` keeps the match's byte range in the original line (`column`) and the display text cut to at most 12 characters before the match with a leading `…`, plus the match range inside that display text (`at`). The end is cut by the row's `truncate()`.
- Opening a hit sets the cursor to the line and selects `column` on it.
- Theme gets one `match_bg()` color, a muted amber close to Claude's.

### Changes tab

- (Builder's call) Enter on a folder row of the changed files tree folds or unfolds it, as in the Files tab; only a file row moves focus into the diff.
- The changed files tree takes focus on a click. Observing the tree state, a new selected file row that differs from the file shown scrolls the diff to it (folder rows do nothing). `mark` must not feed back into this.
- `ChangesView` focus has to cover the tree and the diff, so the shell's "is focus in the panel" and "is focus hidden" checks keep working when the tree has focus.
- Vendored diff: plain Up/Down step a one-line selection through display rows that carry a source line, skipping headers, folds, annotations and collapsed files, crossing files; with nothing selected the first press starts at the first line at the top of the view. Shift+Up/Down extend from the anchor in display order inside the file; a range across sides is allowed (`ChangesView::open` already folds it onto the added side). Both scroll the cursor into view and expand a fold they land in.
- Enter in the diff with selected lines and no focused draft calls `ChangesView::open` with that range. After Esc drops a draft, the cursor stays on the range's last line.

## Left to the builder

- Exact row metrics, the match background value and the trim width, checked against screenshots.
- Test shape, following the existing view tests and the kit's diff tests.
