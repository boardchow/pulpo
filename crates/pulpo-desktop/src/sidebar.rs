use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::Collapsible;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::sidebar::{Sidebar, SidebarItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Size, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, Div, ElementId, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div, px};
use pulpo_server::workspaces::{Kind, Phase, Workspace};

use crate::model::Model;
use crate::spin::Spin;
use crate::{actions, new_workspace, theme};

pub fn repo_name(repo: &Path) -> SharedString {
    repo.file_name().map_or_else(|| repo.display().to_string(), |n| n.to_string_lossy().into_owned()).into()
}

#[derive(Clone, Copy)]
enum Status {
    Busy(&'static str),
    Failed(&'static str),
}

fn select(model: &Entity<Model>, id: u64, cx: &mut App) {
    model.update(cx, |m, cx| {
        m.current = Some(id);
        cx.notify();
    })
}

fn badge(id: String, tooltip: &'static str, icon: impl IntoElement, select_on_click: Option<(u64, Entity<Model>)>) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .aria_label(tooltip)
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
        .when_some(select_on_click, |el, (id, model)| el.cursor_pointer().on_click(move |_, _, cx| select(&model, id, cx)))
        .child(icon)
}

fn row(id: impl Into<ElementId>, active: bool, cx: &App) -> Stateful<Div> {
    let hover = cx.theme().sidebar_accent;
    h_flex().id(id).w_full().h(px(28.)).px_2().gap_2().rounded(px(6.)).text_size(theme::text()).map(|el| if active { el.bg(hover) } else { el.hover(move |el| el.bg(hover)) })
}

fn workspace_row(ws: &Workspace, active: bool, model: &Entity<Model>, cx: &App) -> impl IntoElement {
    let (id, isolated) = (ws.id, ws.kind == Kind::Isolated);
    let status = match &ws.phase {
        Phase::Ready => None,
        Phase::Creating { .. } => Some(Status::Busy("Creating")),
        Phase::SettingUp { .. } => Some(Status::Busy("Setting up")),
        Phase::SetupFailed { .. } => Some(Status::Failed("Setup failed: click for the log")),
        Phase::Removing { .. } => Some(Status::Busy("Removing")),
        Phase::RemoveFailed { .. } => Some(Status::Failed("Removal failed: click for the log")),
    };
    let muted = cx.theme().muted_foreground;
    let (menu_ws, menu_model, row_model) = (ws.clone(), model.clone(), model.clone());
    row(format!("workspace-{id}"), active, cx)
        .role(Role::TreeItem)
        .aria_label(ws.label.clone())
        .aria_selected(active)
        .on_click(move |_, _, cx| select(&row_model, id, cx))
        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(ws.label.clone()))
        .when(isolated, |el| el.child(badge(format!("worktree-{id}"), "Isolated workspace", Icon::new(LucideIcon::GitBranch).xsmall().text_color(muted), None)))
        .when_some(status, |el, status| {
            el.child(match status {
                Status::Busy(text) => badge(format!("status-{id}"), text, Spin::new(format!("spin-{id}"), Size::XSmall, muted), None).into_any_element(),
                Status::Failed(text) => badge(format!("status-{id}"), text, Icon::new(IconName::TriangleAlert).xsmall().text_color(cx.theme().danger), Some((id, model.clone()))).into_any_element(),
            })
        })
        .context_menu(move |menu, _, _| {
            let item = |label: &'static str, run: fn(&Workspace, Entity<Model>, &mut Window, &mut App)| {
                let (ws, model) = (menu_ws.clone(), menu_model.clone());
                PopupMenuItem::new(label).on_click(move |_, window, cx| run(&ws, model.clone(), window, cx))
            };
            menu.item(item("Rename", actions::rename)).item(item("Open in Finder", |ws, _, _, _| actions::open_in_finder(ws))).separator().item(item("Delete", actions::delete))
        })
}

#[derive(Clone)]
pub struct Group {
    repo: PathBuf,
    workspaces: Vec<Workspace>,
    current: Option<u64>,
    model: Entity<Model>,
    first: bool,
}

// The sidebar never shrinks to icons.
impl Collapsible for Group {
    fn is_collapsed(&self) -> bool {
        false
    }

    fn collapsed(self, _: bool) -> Self {
        self
    }
}

impl SidebarItem for Group {
    fn render(self, _: impl Into<ElementId>, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let header = h_flex().h(px(28.)).px_2().text_size(theme::small_text()).text_color(cx.theme().muted_foreground).child(repo_name(&self.repo));
        v_flex()
            .gap_px()
            .when(!self.first, |el| el.pt_4())
            .child(header)
            .children(self.workspaces.iter().map(|ws| workspace_row(ws, self.current == Some(ws.id), &self.model, cx)))
    }
}

pub fn render(model: &Entity<Model>, cx: &App) -> Sidebar<Group> {
    let m = model.read(cx);
    let new = model.clone();
    let new_row = row("sidebar-new-workspace", false, cx)
        .test_support()
        .aria_label("New workspace")
        .on_click(move |_, window, cx| new_workspace::open(new.clone(), window, cx))
        .child(Icon::new(IconName::Plus).size(px(14.)).text_color(cx.theme().muted_foreground))
        .child("New workspace");
    Sidebar::new("sidebar").w_full().border_0().header(new_row).children(m.groups().into_iter().enumerate().map(|(ix, (repo, list))| Group {
        repo,
        workspaces: list.into_iter().cloned().collect(),
        current: m.current,
        model: model.clone(),
        first: ix == 0,
    }))
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px, size};
    use pulpo_server::workspaces::{Kind, Phase, Workspace};

    use crate::model::Model;

    fn open(cx: &mut TestAppContext, kind: Kind, phase: Phase) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<Model>) {
        pulpo_server::paths::use_test_root(&crate::layout::scratch("sidebar"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let ws = Workspace { id: 1, label: "fix".into(), repo: "/a".into(), root: "/a".into(), kind, phase, worktree: None };
        let model = cx.update(|cx| cx.new(|_| Model { workspaces: vec![ws], current: Some(1), link: None, connected: true, upgraded: false, pending: None }));
        let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let handle = cx.update(|cx| gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model.clone(), cx))).unwrap()).0;
        (handle, model)
    }

    #[gpui_kit::test]
    fn a_busy_workspace_shows_a_spinner_that_says_what_it_does(cx: &mut TestAppContext) {
        for (phase, tooltip) in [
            (Phase::Creating { pid: 1 }, "Creating"),
            (Phase::SettingUp { pid: 1, log: "/l".into() }, "Setting up"),
            (Phase::Removing { pid: 1, log: "/l".into() }, "Removing"),
        ] {
            let (handle, _) = open(cx, Kind::Isolated, phase);
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("status-1").label(), Some(tooltip));
                assert!(window.simulate_next_frame(cx) > 0);
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn only_an_isolated_workspace_shows_the_worktree_icon(cx: &mut TestAppContext) {
        for (kind, icon) in [(Kind::Isolated, true), (Kind::Folder, false)] {
            let (handle, _) = open(cx, kind, Phase::Ready);
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.try_find("worktree-1").is_some(), icon);
                assert!(window.try_find("status-1").is_none());
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn a_click_on_the_failure_icon_selects_the_workspace_to_show_its_log(cx: &mut TestAppContext) {
        let (handle, model) = open(cx, Kind::Isolated, Phase::SetupFailed { log: "/l".into() });
        cx.update(|cx| model.update(cx, |m, _| m.current = None));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("status-1").label(), Some("Setup failed: click for the log"));
            window.click("status-1", cx);
        })
        .unwrap();
        assert_eq!(model.read_with(cx, |m, _| m.current), Some(1));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("log-header").label(), Some("Setup failed"));
        })
        .unwrap();
    }
}
