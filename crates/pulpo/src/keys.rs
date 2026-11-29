use std::rc::Rc;

use gpui_kit::base::actions::Confirm;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::{Action, App, AppContext as _, FocusHandle, KeyBinding, Menu, MenuItem, NoAction, ParentElement as _, SharedString, Styled as _, Window, actions, px};

use crate::model::Model;

actions!(pulpo, [NewWorkspace, NextWorkspace, PreviousWorkspace, Quit, NewTerminal, CloseTerminal, CopySelection, Paste, ShowChanges, ShowFiles, ShowNotes, ShowTerminal, TogglePanel, ExpandPanel, ToggleSetupLog, ToggleChangedFiles, ToggleSidebar, OpenPullRequest, FocusComposer, Stop, SaveFile, FindInFile, FindFile, SelectPrevious, SelectNext, FocusDiff, FocusTree, CommentLines, OpenSelected, CommandPalette]);

#[derive(Action, Clone, PartialEq)]
#[action(namespace = pulpo, no_json)]
pub struct SelectWorkspace(pub usize);

const DIGITS: [&str; 9] = ["cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9"];

pub fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-n", NewWorkspace, None),
        KeyBinding::new("cmd-shift-down", NextWorkspace, None),
        KeyBinding::new("cmd-shift-up", PreviousWorkspace, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-t", NewTerminal, None),
        KeyBinding::new("cmd-w", CloseTerminal, None),
        KeyBinding::new("cmd-shift-c", ShowChanges, None),
        KeyBinding::new("cmd-shift-f", ShowFiles, None),
        KeyBinding::new("cmd-shift-n", ShowNotes, None),
        KeyBinding::new("cmd-shift-t", ShowTerminal, None),
        KeyBinding::new("cmd-.", TogglePanel, None),
        KeyBinding::new("cmd-shift-e", ExpandPanel, None),
        KeyBinding::new("cmd-shift-l", ToggleSetupLog, None),
        KeyBinding::new("cmd-shift-b", ToggleChangedFiles, None),
        KeyBinding::new("cmd-b", ToggleSidebar, None),
        KeyBinding::new("cmd-shift-g", OpenPullRequest, None),
        KeyBinding::new("cmd-l", FocusComposer, None),
        KeyBinding::new("cmd-p", FindFile, None),
        KeyBinding::new("cmd-k", CommandPalette, None),
        KeyBinding::new("escape", Stop, Some("Composer")),
        KeyBinding::new("cmd-s", SaveFile, Some("Files")),
        KeyBinding::new("cmd-f", FindInFile, Some("Files")),
        KeyBinding::new("up", SelectPrevious, Some("FilesFilter > Input")),
        KeyBinding::new("down", SelectNext, Some("FilesFilter > Input")),
        KeyBinding::new("enter", OpenSelected, Some("FilesTree > Tree")),
        KeyBinding::new("enter", Confirm { secondary: false }, Some("ChangesTree > Tree")),
        KeyBinding::new("enter", FocusDiff, Some("ChangesTree > Tree")),
        KeyBinding::new("escape", FocusTree, Some("Changes > Diff")),
        KeyBinding::new("enter", CommentLines, Some("Changes > Diff")),
        KeyBinding::new("cmd-c", CopySelection, Some("Terminal")),
        KeyBinding::new("cmd-v", Paste, Some("Terminal")),
        // The kit moves focus on Tab; in a terminal the program gets it.
        KeyBinding::new("tab", NoAction, Some("Terminal")),
        KeyBinding::new("shift-tab", NoAction, Some("Terminal")),
    ]);
    cx.bind_keys(DIGITS.iter().enumerate().map(|(n, key)| KeyBinding::new(key, SelectWorkspace(n), None)));
    cx.set_menus(menus());
}

fn menus() -> Vec<Menu> {
    vec![
        Menu { name: "Pulpo".into(), items: vec![MenuItem::action("Quit", Quit)], disabled: false },
        Menu {
            name: "Workspace".into(),
            items: vec![
                MenuItem::action("New workspace", NewWorkspace),
                MenuItem::action("Next workspace", NextWorkspace),
                MenuItem::action("Previous workspace", PreviousWorkspace),
                MenuItem::separator(),
                MenuItem::action("New terminal", NewTerminal),
                MenuItem::action("Close terminal", CloseTerminal),
            ],
            disabled: false,
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Changes", ShowChanges),
                MenuItem::action("Files", ShowFiles),
                MenuItem::action("Find a file", FindFile),
                MenuItem::action("Notes", ShowNotes),
                MenuItem::action("Terminal", ShowTerminal),
                MenuItem::separator(),
                MenuItem::action("Show or hide the sidebar", ToggleSidebar),
                MenuItem::action("Show or hide the panel", TogglePanel),
                MenuItem::action("Expand the panel", ExpandPanel),
                MenuItem::action("Show or hide the changed files", ToggleChangedFiles),
                MenuItem::action("Open the pull request", OpenPullRequest),
                MenuItem::action("Setup log", ToggleSetupLog),
                MenuItem::action("Composer", FocusComposer),
            ],
            disabled: false,
        },
    ]
}

/// Lists every menu but the app's: Quit's handler is global, so the kit's dispatch and ours would both run it.
pub fn palette(shell: FocusHandle, window: &mut Window, cx: &mut App) {
    let groups: Rc<Vec<(SharedString, Vec<(SharedString, Box<dyn Action>)>)>> = Rc::new(
        menus()
            .into_iter()
            .skip(1)
            .map(|menu| {
                let items = menu.items.into_iter().filter_map(|item| match item {
                    MenuItem::Action { name, action, .. } => Some((name, action)),
                    _ => None,
                });
                (menu.name, items.collect())
            })
            .collect(),
    );
    let state = cx.new(|cx| CommandState::new(window, cx));
    let focus = state.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let (chosen, shell) = (groups.clone(), shell.clone());
        let command = groups.iter().fold(Command::new(&state), |command, (name, items)| {
            command.group(CommandGroup::new().label(name.clone()).items(items.iter().map(|(label, action)| CommandItem::new().label(label.clone()).action(action.boxed_clone()))))
        });
        // The dialog sits outside the shell, so the kit's own dispatch never reaches the shell's handlers.
        let command = command.bordered(false).placeholder("Type a command").on_confirm(move |ix, window, cx| {
            window.close_dialog(cx);
            shell.dispatch_action(chosen[ix.section].1[ix.row].1.as_ref(), window, cx);
        });
        dialog.centered().close_button(false).w(px(520.)).p_0().bg(cx.theme().popover).child(command)
    });
    window.defer(cx, move |window, cx| focus.update(cx, |state, cx| state.focus(window, cx)));
}

impl Model {
    pub fn order(&self) -> Vec<u64> {
        self.groups().into_iter().flat_map(|(_, list)| list.into_iter().map(|w| w.id)).collect()
    }

    pub fn select_nth(&mut self, n: usize) {
        if let Some(id) = self.order().get(n) {
            (self.current, self.new_workspace) = (Some(*id), false);
        }
    }

    pub fn step(&mut self, by: isize) {
        let order = self.order();
        if order.is_empty() {
            return;
        }
        let at = order.iter().position(|id| Some(*id) == self.current).map_or(0, |i| i as isize + by);
        (self.current, self.new_workspace) = (Some(order[at.rem_euclid(order.len() as isize) as usize]), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{self, Layout};
    use crate::shell::Shell;
    use crate::model::tests::ws;
    use gpui_kit::{Bounds, Entity, Focusable as _, Point, TestAppContext, WindowBounds, WindowOptions, px, size};

    fn open(cx: &mut TestAppContext, ids: &[(u64, &str)], current: Option<u64>) -> (gpui_kit::AnyWindowHandle, Entity<Model>) {
        pulpo_server::paths::use_test_root(&layout::scratch("keys"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let workspaces = ids.iter().map(|(id, repo)| ws(*id, repo)).collect();
        let model = cx.update(|cx| cx.new(|_| Model { workspaces, current, link: None, connected: true, upgraded: false, pending: None, ..Default::default() }));
        let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let (handle, shell) = cx.update(|cx| gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| Shell::new(model.clone(), cx))).unwrap());
        cx.update_window(handle, |_, window, cx| window.focus(&shell.focus_handle(cx), cx)).unwrap();
        (handle, model)
    }

    fn dispatch(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle, action: impl Action) {
        cx.update_window(handle, |_, window, cx| window.dispatch_action(Box::new(action), cx)).unwrap();
    }

    fn current(cx: &TestAppContext, model: &Entity<Model>) -> Option<u64> {
        model.read_with(cx, |m, _| m.current)
    }

    #[gpui_kit::test]
    fn command_digits_pick_workspaces_in_sidebar_order(cx: &mut TestAppContext) {
        let (handle, model) = open(cx, &[(1, "/a"), (2, "/b"), (3, "/a")], Some(1));
        dispatch(cx, handle, SelectWorkspace(2));
        assert_eq!(current(cx, &model), Some(2));
        dispatch(cx, handle, NextWorkspace);
        assert_eq!(current(cx, &model), Some(3));
        dispatch(cx, handle, SelectWorkspace(8));
        assert_eq!(current(cx, &model), Some(3));
    }

    #[gpui_kit::test]
    fn stepping_wraps_around_both_ways(cx: &mut TestAppContext) {
        let (handle, model) = open(cx, &[(1, "/a"), (2, "/b"), (3, "/a")], Some(2));
        dispatch(cx, handle, NextWorkspace);
        assert_eq!(current(cx, &model), Some(3));
        dispatch(cx, handle, PreviousWorkspace);
        assert_eq!(current(cx, &model), Some(2));
        dispatch(cx, handle, PreviousWorkspace);
        assert_eq!(current(cx, &model), Some(1));
    }

    #[gpui_kit::test]
    fn stepping_without_workspaces_does_nothing(cx: &mut TestAppContext) {
        let (handle, model) = open(cx, &[], None);
        dispatch(cx, handle, NextWorkspace);
        dispatch(cx, handle, PreviousWorkspace);
        dispatch(cx, handle, SelectWorkspace(0));
        assert_eq!(current(cx, &model), None);
    }

    #[gpui_kit::test]
    fn the_palette_runs_the_picked_command_in_the_shell(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        let (handle, _) = open(cx, &[(1, "/a")], Some(1));
        dispatch(cx, handle, CommandPalette);
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.input("sidebar", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.press("enter", cx)).unwrap();
        cx.run_until_parked();
        assert!(layout::load().hide_sidebar);
    }

    #[gpui_kit::test]
    fn the_current_workspace_is_saved_when_it_changes(cx: &mut TestAppContext) {
        let (handle, _) = open(cx, &[(1, "/a"), (2, "/a")], Some(1));
        assert_eq!(layout::load(), Layout::default());
        dispatch(cx, handle, SelectWorkspace(0));
        assert_eq!(layout::load().current, Some(2));
    }
}
