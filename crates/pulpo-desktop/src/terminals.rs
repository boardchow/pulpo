use gpui_kit::{AnyElement, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, StyleRefinement, Styled as _, TestSupportExt as _, div};

use crate::model::Model;

pub fn label(index: usize) -> SharedString {
    if index == 0 { "Terminal".into() } else { format!("Terminal {}", index + 1).into() }
}

pub fn pane(id: u32, model: &Entity<Model>, cx: &App) -> AnyElement {
    let Some(view) = model.read(cx).views.get(&id) else { return div().into_any_element() };
    // Cached, so a spinner elsewhere redraws the window without repainting every terminal.
    let body = view.clone().cached(StyleRefinement::default().size_full());
    div().id(SharedString::from(format!("pane-{id}"))).test_support().size_full().child(body).into_any_element()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
    use gpui_kit::{AnyWindowHandle, AppContext as _, Bounds, Entity, Focusable as _, MouseButton, Point, TestAppContext, WindowBounds, WindowOptions, point, px, size};
    use pulpo_server::client::Event;
    use pulpo_server::proto::{ChatInfo, ChatStatus, TermInfo, ToClient, ToServer};
    use pulpo_server::screen::{Modes, MouseMode, Screen};

    use crate::layout;
    use crate::model::Model;
    use crate::model::tests::ws;
    use crate::shell::Shell;

    fn info(id: u32, working: bool, unread: bool) -> TermInfo {
        TermInfo { id, tag: format!("t{id}"), workspace: 1, title: String::new(), cwd: format!("/code/shop{id}").into(), working, unread }
    }

    type Typed = Arc<Mutex<Vec<(u32, Vec<u8>)>>>;

    struct Opened {
        handle: AnyWindowHandle,
        model: Entity<Model>,
        sent: Arc<Mutex<Vec<ToServer>>>,
        typed: Typed,
    }

    impl Opened {
        fn apply(&self, cx: &mut TestAppContext, event: Event) {
            let model = self.model.clone();
            cx.update_window(self.handle, |_, window, cx| model.update(cx, |m, cx| m.apply(event, window, cx))).unwrap();
            cx.run_until_parked();
        }

        fn terminals(&self, cx: &mut TestAppContext, list: Vec<TermInfo>) {
            self.apply(cx, Event::Message(ToClient::Terminals { list }));
        }

        fn window<R>(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App) -> R) -> R {
            let result = cx.update_window(self.handle, |_, window, cx| {
                window.render_frame(cx);
                let result = f(window, cx);
                window.render_frame(cx);
                result
            });
            cx.run_until_parked();
            result.unwrap()
        }

        fn click(&self, cx: &mut TestAppContext, id: &'static str) {
            self.window(cx, |window, cx| window.click(id, cx));
        }

        fn take(&self) -> Vec<ToServer> {
            std::mem::take(&mut *self.sent.lock().unwrap())
        }

        fn focused(&self, cx: &mut TestAppContext, id: u32) -> bool {
            let model = self.model.clone();
            self.window(cx, |window, cx| model.read(cx).views[&id].focus_handle(cx).is_focused(window))
        }
    }

    fn open(cx: &mut TestAppContext, list: Vec<TermInfo>) -> Opened {
        pulpo_server::paths::use_test_root(&layout::scratch("terminals"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
            crate::keys::bind(cx);
        });
        let (link, sent, typed) = pulpo_server::client::recorder_with_input();
        let model = cx.update(|cx| cx.new(|_| Model { workspaces: vec![ws(1, "/code/shop")], current: Some(1), link: Some(link), connected: true, ..Default::default() }));
        let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let shell_model = model.clone();
        let (handle, shell) = cx.update(|cx| gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| Shell::new(shell_model, cx))).unwrap());
        cx.update_window(handle, |_, window, cx| window.focus(&shell.focus_handle(cx), cx)).unwrap();
        let opened = Opened { handle, model, sent, typed };
        opened.terminals(cx, list);
        opened
    }

    #[gpui_kit::test]
    fn plus_opens_a_new_terminal_tab_and_shows_it(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false)]);
        o.click(cx, "tab-terminal");
        o.take();
        o.click(cx, "new-terminal");
        assert!(o.take().iter().any(|m| matches!(m, ToServer::Spawn { workspace: 1, rows, cols } if *rows > 1 && *cols > 1)));
        o.apply(cx, Event::Message(ToClient::Spawned { workspace: 1, id: 2 }));
        o.terminals(cx, vec![info(1, false, false), info(2, false, false)]);
        let (label, selected, panes) = o.window(cx, |window, _| (window.find("tab-terminal-2").label().map(String::from), window.find("tab-terminal-2").selected(), (window.try_find("pane-1").is_some(), window.try_find("pane-2").is_some())));
        assert_eq!((label.as_deref(), selected, panes), (Some("Terminal 2"), Some(true), (false, true)));
        assert!(o.focused(cx, 2));
        o.click(cx, "tab-terminal");
        assert!(o.window(cx, |window, _| window.try_find("pane-1").is_some()) && o.focused(cx, 1));
    }

    #[gpui_kit::test]
    fn the_focused_terminal_is_where_run_types(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false), info(2, false, false)]);
        o.click(cx, "tab-terminal-2");
        assert_eq!(o.model.read_with(cx, |m, _| m.last_terminal.get(&1).copied()), Some(2));
        o.click(cx, "tab-terminal");
        assert_eq!(o.model.read_with(cx, |m, _| m.last_terminal.get(&1).copied()), Some(1));
    }

    #[gpui_kit::test]
    fn open_in_terminal_runs_the_resume_command_in_a_new_terminal(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false)]);
        o.click(cx, "tab-terminal");
        assert!(o.window(cx, |window, _| window.try_find("open-in-terminal").is_none()));
        let chat = ChatInfo { workspace: 1, agent: "Claude".into(), status: ChatStatus::Quiet, session: Some("s1".into()), read_only: false, error: None, queued: 0, queue: vec![], commands: vec![], modes: None, options: vec![], resume: Some("claude --resume s1".into()), usage: None };
        o.apply(cx, Event::Message(ToClient::Chats { list: vec![chat], upgrade_waiting: 0 }));
        o.window(cx, |window, _| assert_eq!(window.find("open-in-terminal").description(), Some("Open in terminal")));
        o.take();
        o.click(cx, "open-in-terminal");
        assert!(o.take().iter().any(|m| matches!(m, ToServer::Run { workspace: 1, terminal: None, command, .. } if command == "claude --resume s1")));
        o.apply(cx, Event::Message(ToClient::Spawned { workspace: 1, id: 2 }));
        o.terminals(cx, vec![info(1, false, false), info(2, false, false)]);
        assert!(o.focused(cx, 2));
    }

    #[gpui_kit::test]
    fn cmd_w_closes_the_focused_terminal_but_never_the_main_one(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false), info(2, false, false), info(3, false, false)]);
        o.click(cx, "tab-terminal");
        o.take();
        o.window(cx, |window, cx| window.press("cmd-w", cx));
        assert_eq!(o.take(), [], "the main terminal stays");
        o.click(cx, "tab-terminal-2");
        o.take();
        o.window(cx, |window, cx| window.press("cmd-w", cx));
        assert_eq!(o.take(), [ToServer::Close { id: 2 }]);
        o.terminals(cx, vec![info(1, false, false)]);
        o.window(cx, |window, cx| window.press("cmd-t", cx));
        assert!(o.take().iter().any(|m| matches!(m, ToServer::Spawn { workspace: 1, .. })), "the app keeps its shortcuts once the focused terminal is gone");
    }

    #[gpui_kit::test]
    fn closing_the_shown_terminal_shows_the_first(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false), info(2, false, false)]);
        o.click(cx, "tab-terminal-2");
        o.terminals(cx, vec![info(1, false, false)]);
        assert_eq!(o.window(cx, |window, _| (window.try_find("pane-1").is_some(), window.find("tab-terminal").selected())), (true, Some(true)));
    }

    #[gpui_kit::test]
    fn typing_in_the_focused_pane_sends_input_bytes(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false), info(2, false, false)]);
        o.click(cx, "tab-terminal");
        o.click(cx, "term-1");
        o.window(cx, |window, cx| {
            window.input("lé", cx);
            window.press("enter", cx);
            window.press("tab", cx);
        });
        let typed: Vec<(u32, String)> = o.typed.lock().unwrap().iter().map(|(id, bytes)| (*id, String::from_utf8_lossy(bytes).into_owned())).collect();
        assert_eq!(typed, [(1, "l".into()), (1, "é".into()), (1, "\r".into()), (1, "\t".into())]);
        o.take();
        o.window(cx, |window, cx| window.press("cmd-t", cx));
        assert!(o.take().iter().any(|m| matches!(m, ToServer::Spawn { workspace: 1, .. })), "command shortcuts reach the app");
        assert_eq!(o.typed.lock().unwrap().len(), 4);
    }

    #[gpui_kit::test]
    fn the_tab_shows_a_dot_while_a_hidden_terminal_works(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, true, false)]);
        let activity = |cx: &mut TestAppContext| o.window(cx, |window, _| window.try_find("terminal-activity-1").and_then(|a| a.label().map(String::from)));
        assert_eq!(activity(cx).as_deref(), Some("Working"));
        o.terminals(cx, vec![info(1, false, true)]);
        assert_eq!(activity(cx).as_deref(), Some("Unread"));
        o.take();
        o.click(cx, "tab-terminal");
        assert_eq!(activity(cx), None);
        let sent = o.take();
        assert!(sent.contains(&ToServer::Seen { id: 1 }) && sent.contains(&ToServer::Watch { ids: vec![1] }), "{sent:?}");
        o.click(cx, "tab-changes");
        assert_eq!(o.take(), [ToServer::Watch { ids: vec![] }]);
    }

    #[gpui_kit::test]
    fn a_ready_workspace_gets_its_first_shell_once(cx: &mut TestAppContext) {
        let o = open(cx, vec![]);
        o.terminals(cx, vec![]);
        let spawns: Vec<ToServer> = o.take().into_iter().filter(|m| matches!(m, ToServer::Spawn { .. })).collect();
        assert_eq!(spawns, [ToServer::Spawn { workspace: 1, rows: 24, cols: 80 }]);
        let link = o.model.read_with(cx, |m, _| m.link.clone());
        o.model.update(cx, |m, cx| {
            (m.link, m.listed) = (None, false);
            cx.notify();
        });
        cx.run_until_parked();
        o.model.update(cx, |m, _| m.link = link);
        o.terminals(cx, vec![]);
        assert_eq!(o.take().into_iter().filter(|m| matches!(m, ToServer::Spawn { .. })).count(), 1, "a restarted server without terminals gets the shell again");
    }

    #[gpui_kit::test]
    fn the_terminal_tab_focuses_the_main_terminal(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false)]);
        o.click(cx, "tab-terminal");
        assert!(o.focused(cx, 1));
    }

    #[gpui_kit::test]
    fn plus_focuses_the_new_terminal_once_it_is_listed(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false)]);
        o.click(cx, "tab-terminal");
        o.click(cx, "new-terminal");
        o.apply(cx, Event::Message(ToClient::Spawned { workspace: 1, id: 2 }));
        o.terminals(cx, vec![info(1, false, false), info(2, false, false)]);
        assert!(o.focused(cx, 2));
    }

    #[gpui_kit::test]
    fn a_failed_spawn_leaves_no_focus_request_behind(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false)]);
        o.click(cx, "new-terminal");
        assert!(o.model.read_with(cx, |m, _| m.focus_spawned));
        o.apply(cx, Event::Message(ToClient::Error { message: "could not start a terminal".into() }));
        assert!(!o.model.read_with(cx, |m, _| m.focus_spawned));
        o.model.update(cx, |m, _| m.link = None);
        o.click(cx, "new-terminal");
        assert!(!o.model.read_with(cx, |m, _| m.focus_spawned), "nothing was asked without a link");
    }

    #[gpui_kit::test]
    fn a_reported_drag_released_outside_the_pane_still_ends(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false)]);
        o.click(cx, "tab-terminal");
        let modes = Modes { mouse: MouseMode::Drag, sgr_mouse: true, ..Modes::default() };
        o.apply(cx, Event::Screen(1, Screen { rows: 24, cols: 80, full: true, lines: vec![], cursor: None, modes, display_offset: 0, history: 0, selection: vec![] }));
        let pane = o.window(cx, |window, _| window.find("term-1").bounds());
        let outside = point(px(40.), px(400.));
        o.window(cx, |window, cx| {
            window.pointer_down(pane.center(), MouseButton::Left, cx);
            window.pointer_move(outside, Some(MouseButton::Left), cx);
            window.pointer_up(outside, MouseButton::Left, cx);
        });
        let reports: Vec<String> = o.typed.lock().unwrap().iter().map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned()).collect();
        assert!(reports.len() == 3 && reports[0].ends_with('M') && reports[1].starts_with("\x1b[<32;1;") && reports[2].starts_with("\x1b[<0;1;") && reports[2].ends_with('m'), "{reports:?}");
    }

    #[gpui_kit::test]
    fn only_extra_terminal_tabs_close(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false), info(2, false, false)]);
        o.click(cx, "tab-terminal");
        o.take();
        let (main, other) = o.window(cx, |window, cx| {
            window.hover("tab-terminal-2", cx);
            window.render_frame(cx);
            (window.try_find("close-1").is_some(), window.try_find("close-2").is_some())
        });
        assert_eq!((main, other), (false, true));
        o.window(cx, |window, cx| {
            window.hover("tab-terminal-2", cx);
            window.click("close-2", cx);
        });
        assert_eq!(o.take(), [ToServer::Close { id: 2 }]);
    }

    #[gpui_kit::test]
    fn many_terminal_tabs_scroll_with_plus_and_the_panel_buttons_in_view(cx: &mut TestAppContext) {
        let o = open(cx, (1..=15).map(|id| info(id, false, false)).collect());
        o.click(cx, "tab-terminal");
        o.click(cx, "new-terminal");
        o.apply(cx, Event::Message(ToClient::Spawned { workspace: 1, id: 16 }));
        o.terminals(cx, (1..=16).map(|id| info(id, false, false)).collect());
        o.window(cx, |_, _| ());
        let (strip, newest, plus, hide) = o.window(cx, |window, _| (window.find("panel-tabs").bounds(), window.find("tab-terminal-16").bounds(), window.find("new-terminal").bounds(), window.find("hide-panel").bounds()));
        assert!(plus.right() <= hide.left() && plus.left() >= strip.right(), "{strip:?} {plus:?} {hide:?}");
        assert!(newest.left() >= strip.left() && newest.right() <= strip.right(), "the new tab scrolls into view: {strip:?} {newest:?}");
    }

    #[gpui_kit::test]
    fn panel_shortcuts_switch_tabs_and_toggle_the_panel(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false)]);
        let selected = |cx: &mut TestAppContext, id: &'static str| o.window(cx, |window, _| window.find(id).selected());
        o.window(cx, |window, cx| window.press("cmd-shift-f", cx));
        assert_eq!(selected(cx, "tab-files"), Some(true));
        o.window(cx, |window, cx| window.press("cmd-shift-c", cx));
        assert_eq!(selected(cx, "tab-changes"), Some(true));
        o.window(cx, |window, cx| window.press("cmd-shift-t", cx));
        assert_eq!(selected(cx, "tab-terminal"), Some(true));
        assert!(o.focused(cx, 1));
        o.window(cx, |window, cx| window.press("cmd-.", cx));
        assert_eq!(layout::load().panel, layout::Panel::Hidden);
        o.window(cx, |window, cx| window.press("cmd-.", cx));
        assert_eq!(layout::load().panel, layout::Panel::Shown);
        o.window(cx, |window, cx| window.press("cmd-shift-e", cx));
        assert_eq!(layout::load().panel, layout::Panel::Expanded);
    }

    #[gpui_kit::test]
    fn the_plus_follows_the_tabs_and_stays_put_when_the_mark_comes_and_goes(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false), info(2, false, false)]);
        let gaps = |cx: &mut TestAppContext| {
            o.window(cx, |window, _| {
                let (changes, files, last, plus) = (window.find("tab-changes").bounds(), window.find("tab-files").bounds(), window.find("tab-terminal-2").bounds(), window.find("new-terminal").bounds());
                (files.left() - changes.right(), plus.left() - last.right(), plus.left())
            })
        };
        let (between_tabs, before_plus, plus) = gaps(cx);
        assert_eq!(before_plus, between_tabs);
        o.terminals(cx, vec![info(1, true, false), info(2, false, false)]);
        assert_eq!(gaps(cx).2, plus);
    }
}
