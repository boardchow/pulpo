use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, StyledExt as _, TitleBar, h_flex, h_resizable, resizable_panel, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _, TestSupportExt as _, Window, div, px, rgb, svg};
use pulpo_server::workspaces::Phase;

use crate::keys::{NewWorkspace, NextWorkspace, PreviousWorkspace, SelectWorkspace};
use crate::layout::{self, Layout};
use crate::model::Model;
use crate::new_workspace;
use crate::setup_log::{self, LogView};
use crate::sidebar::{self, repo_name};

const TABS: [(&str, &str); 3] = [("Changes", "Arrives in slice 4"), ("Files", "Arrives in slice 5"), ("Terminal", "Arrives in slice 2")];

pub struct Shell {
    model: Entity<Model>,
    tab: usize,
    layout: Layout,
    log: Option<(PathBuf, Entity<LogView>)>,
    log_open: bool,
    has_log: bool,
    log_key: Option<(u64, std::mem::Discriminant<Phase>)>,
    focus: FocusHandle,
}

impl Shell {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |this, model, cx| {
            let current = model.read(cx).current;
            if current != this.layout.current {
                this.layout.current = current;
                this.log_open = false;
                layout::save(&this.layout);
            }
            this.refresh_has_log(cx);
            cx.notify();
        })
        .detach();
        let mut this = Self { model, tab: 0, layout: layout::load(), log: None, log_open: false, has_log: false, log_key: None, focus: cx.focus_handle() };
        this.refresh_has_log(cx);
        this
    }

    fn refresh_has_log(&mut self, cx: &mut Context<Self>) {
        let current = self.model.read(cx).current();
        let key = current.map(|ws| (ws.id, std::mem::discriminant(&ws.phase)));
        if key == self.log_key {
            return;
        }
        self.log_key = key;
        self.has_log = false;
        let Some(path) = current.filter(|ws| ws.phase == Phase::Ready).and_then(setup_log::log_path) else { return };
        cx.spawn(async move |this, cx| {
            let exists = cx.background_spawn(async move { path.exists() }).await;
            this.update(cx, |this, cx| {
                if this.log_key == key {
                    this.has_log = exists;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn toggle_group(&mut self, repo: PathBuf, cx: &mut Context<Self>) {
        match self.layout.collapsed.iter().position(|r| *r == repo) {
            Some(ix) => _ = self.layout.collapsed.remove(ix),
            None => self.layout.collapsed.push(repo),
        }
        layout::save(&self.layout);
        cx.notify();
    }

    fn change(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Model)) {
        self.model.update(cx, |m, cx| {
            f(m);
            cx.notify();
        });
    }
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn placeholder(text: impl Into<SharedString>, cx: &Context<Shell>) -> impl IntoElement {
    v_flex().size_full().items_center().justify_center().text_size(crate::theme::text()).text_color(cx.theme().muted_foreground).child(text.into())
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let muted = cx.theme().muted_foreground;
        let current = m.current().cloned();
        let shows_log = current.as_ref().filter(|ws| self.log_open || ws.phase != Phase::Ready);
        let wanted = shows_log.and_then(setup_log::log_path);
        let live = shows_log.is_some_and(|ws| setup_log::busy(&ws.phase));
        let reusable = self.log.as_ref().is_some_and(|(path, view)| Some(path) == wanted.as_ref() && (!live || view.read(cx).live));
        if !reusable {
            self.log = wanted.map(|path| (path.clone(), cx.new(|cx| LogView::new(path, live, cx))));
        }
        if let Some((_, view)) = &self.log {
            view.update(cx, |view, _| view.live = live);
        }
        let setup_log_button = current
            .as_ref()
            .filter(|ws| ws.phase == Phase::Ready && !self.log_open && self.has_log)
            .map(|_| Button::new("setup-log").ghost().small().label("Setup log").mr_3().on_click(cx.listener(|this, _, _, cx| {
                this.log_open = true;
                cx.notify();
            })));
        let chat = match shows_log {
            Some(ws) => {
                let close = (ws.phase == Phase::Ready).then(|| {
                    Button::new("close-log").ghost().small().icon(IconName::Close).on_click(cx.listener(|this, _, _, cx| {
                        this.log_open = false;
                        cx.notify();
                    }))
                });
                setup_log::live(ws, self.log.as_ref().map(|(_, view)| view), close, cx)
            }
            None => placeholder("Chat arrives in slice 3", cx).into_any_element(),
        };
        let m = self.model.read(cx);
        let title = h_flex()
            .gap_2()
            .text_sm()
            .when_some(m.current(), |el, ws| {
                let branch = ws.worktree.as_ref().and_then(|wt| wt.branch.clone());
                el.child(div().font_semibold().child(repo_name(&ws.repo)))
                    .child(div().text_color(muted).child("/"))
                    .child(ws.label.clone())
                    .when_some(branch, |el, branch| el.child(div().text_color(muted).child(branch)))
            })
            .when(!m.connected, |el| el.child(div().text_color(muted).child("Connecting\u{2026}")));
        let body = if m.workspaces.is_empty() {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_4()
                .child(svg().path("pulpo.svg").w(px(96.)).h(px(60.)).text_color(rgb(0x8FA4FF)))
                .child(div().text_color(muted).child("No workspaces"))
                .child(Button::new("new-workspace").primary().label("New workspace").on_click(cx.listener(|this, _, window, cx| new_workspace::open(this.model.clone(), window, cx))))
                .into_any_element()
        } else {
            let panel = v_flex()
                .size_full()
                .bg(cx.theme().title_bar)
                .child(
                    h_flex().id("panel-header").test_support().px_2().h(crate::theme::pane_header()).flex_shrink_0().border_b_1().border_color(cx.theme().border).child(
                        TabBar::new("panel-tabs")
                            .segmented()
                            .small()
                            .selected_index(self.tab)
                            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                this.tab = *ix;
                                cx.notify();
                            }))
                            .children(TABS.map(|(label, _)| Tab::new().label(label)))
                            .suffix(Button::new("new-terminal").ghost().small().icon(IconName::Plus).disabled(true)),
                    ),
                )
                .child(div().flex_1().child(placeholder(TABS[self.tab].1, cx)));
            let size = |ix: usize| self.layout.divider.get(ix).copied().filter(|_| self.layout.divider.len() == 3).map(px);
            let shell = cx.entity();
            h_resizable("main")
                .on_resize(move |state, _, cx| {
                    let divider = state.read(cx).sizes().iter().map(|size| size.as_f32()).collect();
                    shell.update(cx, |this, _| {
                        this.layout.divider = divider;
                        layout::save(&this.layout);
                    });
                })
                .child(resizable_panel().size(size(0).unwrap_or(px(220.))).fixed().child(sidebar::render(&self.model, &self.layout.collapsed, cx)))
                .child(resizable_panel().when_some(size(1), |panel, size| panel.size(size)).child(chat))
                .child(resizable_panel().when_some(size(2), |panel, size| panel.size(size)).child(panel))
                .into_any_element()
        };
        v_flex()
            .key_context("Shell")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewWorkspace, window, cx| new_workspace::open(this.model.clone(), window, cx)))
            .on_action(cx.listener(|this, _: &NextWorkspace, _, cx| this.change(cx, |m| m.step(1))))
            .on_action(cx.listener(|this, _: &PreviousWorkspace, _, cx| this.change(cx, |m| m.step(-1))))
            .on_action(cx.listener(|this, action: &SelectWorkspace, _, cx| this.change(cx, |m| m.select_nth(action.0))))
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(TitleBar::new().child(title).children(setup_log_button))
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::time::Duration;

    use super::*;
    use gpui_kit::test::TestWindowExt;
    use pulpo_server::workspaces::{Kind, Workspace};
    use gpui_kit::{Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px, size};

    #[gpui_kit::test]
    fn shows_the_empty_state_without_workspaces(cx: &mut TestAppContext) {
        pulpo_server::paths::use_test_root(&layout::scratch("shell"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let (handle, _) = cx.update(|cx| {
            let model = cx.new(|_| Model { workspaces: vec![], current: None, link: None, connected: true, upgraded: false, pending: None });
            let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
            let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| Shell::new(model, cx))).unwrap()
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("new-workspace").label(), Some("New workspace"));
        })
        .unwrap();
    }

    fn open(cx: &mut TestAppContext, phase: impl FnOnce(PathBuf) -> Phase, log: Option<&str>) -> (gpui_kit::AnyWindowHandle, Entity<Shell>) {
        let root = layout::scratch("shell-log");
        pulpo_server::paths::use_test_root(&root);
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let setup_log = pulpo_server::scripts::log_path("setup", "shop-fix");
        let worktree = pulpo_server::worktree::Worktree { project: "shop-fix".into(), ..Default::default() };
        let ws = Workspace { id: 1, label: "fix".into(), repo: "/code/shop".into(), root: "/code/shop".into(), kind: Kind::Isolated, phase: phase(setup_log.clone()), worktree: Some(worktree) };
        if let Some(text) = log {
            std::fs::create_dir_all(setup_log.parent().unwrap()).unwrap();
            std::fs::write(&setup_log, text).unwrap();
        }
        let opened = cx.update(|cx| {
            let model = cx.new(|_| Model { workspaces: vec![ws], current: Some(1), link: None, connected: true, upgraded: false, pending: None });
            let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
            let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| Shell::new(model, cx))).unwrap()
        });
        cx.run_until_parked();
        opened
    }

    fn shown(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle) -> (Option<String>, bool, bool) {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            (window.try_find("log-header").and_then(|h| h.label().map(String::from)), window.try_find("setup-log").is_some(), window.try_find("close-log").is_some())
        })
        .unwrap()
    }

    fn lines(cx: &mut TestAppContext, shell: &Entity<Shell>) -> Vec<String> {
        shell.read_with(cx, |shell, cx| shell.log.as_ref().map(|(_, view)| view.read(cx).lines.iter().cloned().collect()).unwrap_or_default())
    }

    #[gpui_kit::test]
    fn the_log_header_lines_up_with_the_panel_tabs(cx: &mut TestAppContext) {
        let (handle, _) = open(cx, |log| Phase::SettingUp { pid: 1, log }, Some("a\n"));
        let (log, panel) = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                (window.find("log-header").bounds(), window.find("panel-header").bounds())
            })
            .unwrap();
        assert_eq!((log.top(), log.bottom()), (panel.top(), panel.bottom()));
    }

    #[gpui_kit::test]
    fn the_main_area_shows_what_the_phase_needs(cx: &mut TestAppContext) {
        let phases: [(fn(PathBuf) -> Phase, &str); 5] = [
            (|log| Phase::SettingUp { pid: 1, log }, "Setting up fix"),
            (|log| Phase::Removing { pid: 1, log }, "Removing fix"),
            (|log| Phase::SetupFailed { log }, "Setup failed"),
            (|log| Phase::RemoveFailed { log }, "Removal failed"),
            (|_| Phase::Creating { pid: 1 }, "Creating the worktree and copying files"),
        ];
        for (phase, header) in phases {
            let (handle, _) = open(cx, phase, None);
            assert_eq!(shown(cx, handle), (Some(header.into()), false, false));
        }
    }

    #[gpui_kit::test]
    fn the_log_is_tailed_live_while_setting_up_and_gives_way_when_ready(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |log| Phase::SettingUp { pid: 1, log }, Some("\x1b[32mgit\x1b[0m\nnpm install\n"));
        shown(cx, handle);
        cx.run_until_parked();
        assert_eq!(lines(cx, &shell), ["git", "npm install"]);
        let path = pulpo_server::scripts::log_path("setup", "shop-fix");
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"done\n").unwrap();
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        assert_eq!(lines(cx, &shell), ["git", "npm install", "done"]);

        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let view = shell.read_with(cx, |shell, _| shell.log.as_ref().unwrap().1.downgrade());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0].phase = Phase::Ready;
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(shown(cx, handle), (None, true, false));
        assert!(lines(cx, &shell).is_empty());
        cx.run_until_parked();
        assert!(view.upgrade().is_none());
    }

    #[gpui_kit::test]
    fn a_retry_on_the_same_log_polls_again_and_starts_from_the_new_content(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |log| Phase::RemoveFailed { log }, Some("old failure\n"));
        shown(cx, handle);
        cx.run_until_parked();
        assert_eq!(lines(cx, &shell), ["old failure"]);
        let path = pulpo_server::scripts::log_path("setup", "shop-fix");
        std::fs::write(&path, "retrying\n").unwrap();
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0].phase = Phase::Removing { pid: 1, log: path.clone() };
                cx.notify();
            })
        });
        shown(cx, handle);
        cx.run_until_parked();
        assert_eq!(lines(cx, &shell), ["retrying"]);
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"still going\n").unwrap();
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        assert_eq!(lines(cx, &shell), ["retrying", "still going"]);
    }

    #[gpui_kit::test]
    fn a_finished_phase_stops_the_tail(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |log| Phase::SettingUp { pid: 1, log }, Some("a\n"));
        shown(cx, handle);
        let model = shell.read_with(cx, |shell, _| shell.model.clone());
        let live = |cx: &mut TestAppContext| shell.read_with(cx, |shell, cx| shell.log.as_ref().unwrap().1.read(cx).live);
        assert!(live(cx));
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.workspaces[0].phase = Phase::SetupFailed { log: pulpo_server::scripts::log_path("setup", "shop-fix") };
                cx.notify();
            })
        });
        shown(cx, handle);
        assert!(!live(cx));
    }

    #[gpui_kit::test]
    fn the_setup_log_button_reopens_the_log_and_closes_again(cx: &mut TestAppContext) {
        let (handle, shell) = open(cx, |_| Phase::Ready, Some("npm install\n"));
        assert_eq!(shown(cx, handle), (None, true, false));
        cx.update_window(handle, |_, window, cx| window.click("setup-log", cx)).unwrap();
        assert_eq!(shown(cx, handle), (Some("Setup log".into()), false, true));
        cx.run_until_parked();
        assert_eq!(lines(cx, &shell), ["npm install"]);
        cx.update_window(handle, |_, window, cx| window.click("close-log", cx)).unwrap();
        assert_eq!(shown(cx, handle), (None, true, false));
    }

    #[gpui_kit::test]
    fn the_setup_log_button_needs_a_setup_log(cx: &mut TestAppContext) {
        let (handle, _) = open(cx, |_| Phase::Ready, None);
        assert_eq!(shown(cx, handle), (None, false, false));
    }
}
