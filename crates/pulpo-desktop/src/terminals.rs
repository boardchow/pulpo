use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_resizable, resizable_panel, v_resizable};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{AnyElement, App, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, SharedString, StyleRefinement, Styled as _, TestSupportExt as _, div, px};
use pulpo_server::proto::ToServer;
use serde::{Deserialize, Serialize};

use crate::model::Model;
use crate::theme;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Node {
    Leaf(String),
    Split { down: bool, a: Box<Node>, b: Box<Node> },
}

/// The first terminal is the whole tab, then each new one splits the last leaf across its parent's direction.
pub fn add(tree: Option<Node>, tag: String) -> Node {
    fn split_last(node: Node, tag: String, down: bool) -> Node {
        match node {
            Node::Leaf(_) => Node::Split { down, a: Box::new(node), b: Box::new(Node::Leaf(tag)) },
            Node::Split { down: across, a, b } => Node::Split { down: across, a, b: Box::new(split_last(*b, tag, !across)) },
        }
    }
    match tree {
        None => Node::Leaf(tag),
        Some(tree) => split_last(tree, tag, true),
    }
}

pub fn remove(tree: Node, tag: &str) -> Option<Node> {
    match tree {
        Node::Leaf(t) => (t != tag).then_some(Node::Leaf(t)),
        Node::Split { down, a, b } => match (remove(*a, tag), remove(*b, tag)) {
            (Some(a), Some(b)) => Some(Node::Split { down, a: Box::new(a), b: Box::new(b) }),
            (a, b) => a.or(b),
        },
    }
}

pub fn arrange(tree: Option<Node>, live: &[&str]) -> Option<Node> {
    let gone: Vec<String> = tree.iter().flat_map(leaves).filter(|tag| !live.contains(tag)).map(String::from).collect();
    let tree = gone.iter().fold(tree, |tree, tag| tree.and_then(|t| remove(t, tag)));
    live.iter().fold(tree, |tree, tag| if tree.as_ref().is_some_and(|t| leaves(t).contains(tag)) { tree } else { Some(add(tree, tag.to_string())) })
}

pub fn leaves(node: &Node) -> Vec<&str> {
    match node {
        Node::Leaf(tag) => vec![tag.as_str()],
        Node::Split { a, b, .. } => [leaves(a), leaves(b)].concat(),
    }
}

/// The top-left terminal stays open: only its own shell exiting ends it.
pub fn main(node: &Node) -> &str {
    match node {
        Node::Leaf(tag) => tag,
        Node::Split { a, .. } => main(a),
    }
}

// shortcut: split sizes are not kept, so a restart evens them out again; save the ResizableState sizes when someone asks.
pub fn render(node: &Node, main: &str, model: &Entity<Model>, cx: &App) -> AnyElement {
    match node {
        Node::Leaf(tag) => pane(tag, tag == main, model, cx),
        Node::Split { down, a, b } => {
            let id = SharedString::from(format!("split-{}", leaves(a).last().copied().unwrap_or_default()));
            let group = if *down { v_resizable(id) } else { h_resizable(id) };
            group.child(resizable_panel().child(render(a, main, model, cx))).child(resizable_panel().child(render(b, main, model, cx))).into_any_element()
        }
    }
}

fn pane(tag: &str, main: bool, model: &Entity<Model>, cx: &App) -> AnyElement {
    let m = model.read(cx);
    let Some((id, view)) = m.terminals.iter().find(|t| t.tag == tag).and_then(|t| Some((t.id, m.views.get(&t.id)?))) else { return div().into_any_element() };
    let group: SharedString = format!("pane-{id}").into();
    let closer = model.clone();
    let close = div()
        .absolute()
        .top_1()
        .right_1()
        .rounded(px(6.))
        .bg(theme::raised())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .invisible()
        .group_hover(group.clone(), |style| style.visible())
        .child(
            Button::new(format!("close-{id}"))
                .ghost()
                .small()
                .icon(Icon::new(IconName::Close).size(theme::icon_size()).text_color(cx.theme().foreground))
                .tooltip("Close terminal")
                .on_click(move |_, _, cx| closer.read(cx).send(&ToServer::Close { id })),
        );
    // Cached, so a spinner elsewhere redraws the window without repainting every terminal.
    let body = view.clone().cached(StyleRefinement::default().size_full());
    div().id(group.clone()).test_support().group(group).relative().size_full().child(body).when(!main, |el| el.child(close)).into_any_element()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
    use gpui_kit::{AnyWindowHandle, AppContext as _, Bounds, Entity, Focusable as _, MouseButton, Point, TestAppContext, WindowBounds, WindowOptions, point, px, size};
    use pulpo_server::client::Event;
    use pulpo_server::proto::{TermInfo, ToClient, ToServer};
    use pulpo_server::screen::{Modes, MouseMode, Screen};

    use super::*;
    use crate::layout;
    use crate::model::Model;
    use crate::model::tests::ws;
    use crate::shell::Shell;

    fn leaf(tag: &str) -> Box<Node> {
        Box::new(Node::Leaf(tag.into()))
    }

    fn split(down: bool, a: Box<Node>, b: Box<Node>) -> Box<Node> {
        Box::new(Node::Split { down, a, b })
    }

    #[test]
    fn add_follows_pulpos_layout_rule() {
        let one = add(None, "1".into());
        assert_eq!(one, Node::Leaf("1".into()));
        let two = add(Some(one), "2".into());
        assert_eq!(two, *split(true, leaf("1"), leaf("2")));
        let three = add(Some(two), "3".into());
        assert_eq!(three, *split(true, leaf("1"), split(false, leaf("2"), leaf("3"))));
        let four = add(Some(three), "4".into());
        assert_eq!(four, *split(true, leaf("1"), split(false, leaf("2"), split(true, leaf("3"), leaf("4")))));
    }

    #[test]
    fn remove_collapses_the_parent() {
        let tree = *split(true, leaf("1"), split(false, leaf("2"), leaf("3")));
        assert_eq!(remove(tree.clone(), "2"), Some(*split(true, leaf("1"), leaf("3"))));
        assert_eq!(remove(tree.clone(), "1"), Some(*split(false, leaf("2"), leaf("3"))));
        assert_eq!((main(&tree), remove(tree.clone(), "1").as_ref().map(main)), ("1", Some("2")), "the next terminal becomes the main one");
        assert_eq!(remove(tree.clone(), "9"), Some(tree));
        assert_eq!(remove(Node::Leaf("1".into()), "1"), None);
    }

    #[test]
    fn arrange_drops_gone_and_adds_new() {
        let tree = *split(true, leaf("1"), split(false, leaf("2"), leaf("3")));
        assert_eq!(arrange(Some(tree), &["3", "1", "4"]), Some(*split(true, leaf("1"), split(false, leaf("3"), leaf("4")))));
        assert_eq!(arrange(None, &["5", "6"]), Some(*split(true, leaf("5"), leaf("6"))));
        assert_eq!(arrange(Some(Node::Leaf("1".into())), &[]), None);
    }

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
    fn plus_spawns_and_the_new_terminal_appears_below(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false)]);
        o.click(cx, "tab-terminal");
        o.take();
        o.click(cx, "new-terminal");
        assert!(o.take().iter().any(|m| matches!(m, ToServer::Spawn { workspace: 1, rows, cols } if *rows > 1 && *cols > 1)));
        o.terminals(cx, vec![info(1, false, false), info(2, false, false)]);
        o.apply(cx, Event::Message(ToClient::Spawned { workspace: 1, id: 2 }));
        let (top, bottom) = o.window(cx, |window, _| (window.find("pane-1").bounds(), window.find("pane-2").bounds()));
        assert!(bottom.top() >= top.bottom() && top.left() == bottom.left(), "{top:?} {bottom:?}");
        assert_eq!(layout::load().terminals.get(&1), Some(&*split(true, leaf("t1"), leaf("t2"))));
        assert!(o.focused(cx, 2));
    }

    #[gpui_kit::test]
    fn cmd_w_closes_the_focused_terminal_but_never_the_main_one(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false), info(2, false, false), info(3, false, false)]);
        o.click(cx, "tab-terminal");
        o.click(cx, "term-1");
        o.take();
        o.window(cx, |window, cx| window.press("cmd-w", cx));
        assert_eq!(o.take(), [], "the main terminal stays");
        o.click(cx, "term-2");
        o.take();
        o.window(cx, |window, cx| window.press("cmd-w", cx));
        assert_eq!(o.take(), [ToServer::Close { id: 2 }]);
        o.window(cx, |window, cx| {
            window.hover("pane-3", cx);
            window.click("close-3", cx);
        });
        assert_eq!(o.take(), [ToServer::Close { id: 3 }]);
        o.terminals(cx, vec![info(1, false, false)]);
        o.window(cx, |window, cx| window.press("cmd-t", cx));
        assert!(o.take().iter().any(|m| matches!(m, ToServer::Spawn { workspace: 1, .. })), "the app keeps its shortcuts once the focused terminal is gone");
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
        let activity = |cx: &mut TestAppContext| o.window(cx, |window, _| window.try_find("terminal-activity").and_then(|a| a.label().map(String::from)));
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
    fn only_the_other_panes_offer_a_close_button(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false), info(2, false, false)]);
        o.click(cx, "tab-terminal");
        let (main, other) = o.window(cx, |window, cx| {
            window.hover("pane-2", cx);
            window.render_frame(cx);
            (window.try_find("close-1").is_some(), window.try_find("close-2").is_some())
        });
        assert_eq!((main, other), (false, true));
    }

    #[gpui_kit::test]
    fn the_plus_follows_the_tabs_and_stays_put_when_the_mark_comes_and_goes(cx: &mut TestAppContext) {
        let o = open(cx, vec![info(1, false, false)]);
        let gaps = |cx: &mut TestAppContext| {
            o.window(cx, |window, _| {
                let (changes, files, terminal, plus) = (window.find("tab-changes").bounds(), window.find("tab-files").bounds(), window.find("tab-terminal").bounds(), window.find("new-terminal").bounds());
                (files.left() - changes.right(), plus.left() - terminal.right(), plus.left())
            })
        };
        let (between_tabs, before_plus, plus) = gaps(cx);
        assert_eq!(before_plus, between_tabs);
        o.terminals(cx, vec![info(1, true, false)]);
        assert_eq!(gaps(cx).2, plus);
    }
}
