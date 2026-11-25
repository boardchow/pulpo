use std::path::Path;

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::sidebar::{Sidebar, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, Entity, InteractiveElement as _, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div};
use pulpo_server::workspaces::{Kind, Phase, Workspace};

use crate::model::Model;
use crate::{actions, new_workspace};

pub fn repo_name(repo: &Path) -> SharedString {
    repo.file_name().map_or_else(|| repo.display().to_string(), |n| n.to_string_lossy().into_owned()).into()
}

pub fn render(model: &Entity<Model>, cx: &App) -> Sidebar<SidebarGroup<SidebarMenu>> {
    let m = model.read(cx);
    Sidebar::new("sidebar")
        .w_full()
        .header(SidebarHeader::new().w_full().child(Button::new("sidebar-new-workspace").outline().small().w_full().icon(IconName::Plus).label("New workspace").on_click({
            let model = model.clone();
            move |_, window, cx| new_workspace::open(model.clone(), window, cx)
        })))
        .children(m.groups().into_iter().map(|(repo, list)| {
            SidebarGroup::new(repo_name(&repo)).child(SidebarMenu::new().children(list.into_iter().map(|ws| {
                let (id, folder) = (ws.id, ws.kind == Kind::Folder);
                let (status, log) = match &ws.phase {
                    Phase::Ready => (None, None),
                    Phase::Creating { .. } => (Some(("creating", false)), None),
                    Phase::SettingUp { .. } => (Some(("setting up", false)), None),
                    Phase::SetupFailed { log } => (Some(("setup failed", true)), Some(log.clone())),
                    Phase::Removing { .. } => (Some(("removing", false)), None),
                    Phase::RemoveFailed { log } => (Some(("remove failed", true)), Some(log.clone())),
                };
                let menu_ws = ws.clone();
                let menu_model = model.clone();
                let model = model.clone();
                SidebarMenuItem::new(ws.label.clone())
                    .active(m.current == Some(id))
                    .on_click(move |_, _, cx| {
                        model.update(cx, |m, cx| {
                            m.current = Some(id);
                            cx.notify();
                        })
                    })
                    .context_menu(move |menu, _, _| {
                        let item = |label: &'static str, run: fn(&Workspace, Entity<Model>, &mut Window, &mut App)| {
                            let (ws, model) = (menu_ws.clone(), menu_model.clone());
                            PopupMenuItem::new(label).on_click(move |_, window, cx| run(&ws, model.clone(), window, cx))
                        };
                        menu.item(item("Rename", actions::rename))
                            .when(menu_ws.kind == Kind::Isolated, |menu| menu.item(item("Reset database", actions::reset_database)))
                            .item(item("Open in Finder", |ws, _, _, _| actions::open_in_finder(ws)))
                            .separator()
                            .item(item("Delete", actions::delete))
                    })
                    .suffix(move |_, cx| {
                        h_flex()
                            .gap_1()
                            .when_some(status, |el, (text, failed)| {
                                let color = if failed { cx.theme().danger } else { cx.theme().muted_foreground };
                                el.child(
                                    div()
                                        .id(format!("status-{id}"))
                                        .test_support()
                                        .aria_label(text)
                                        .text_xs()
                                        .text_color(color)
                                        .when_some(log.clone(), |el, log| el.cursor_pointer().on_click(move |_, window, cx| actions::show_log(&log, window, cx)))
                                        .child(text),
                                )
                            })
                            .when(folder, |el| el.child(Tag::secondary().xsmall().child("folder")))
                    })
            })))
        }))
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px, size};
    use pulpo_server::workspaces::{Kind, Phase, Workspace};

    use crate::model::Model;

    fn open(cx: &mut TestAppContext, phase: Phase) -> gpui_kit::AnyWindowHandle {
        pulpo_server::paths::use_test_root(&crate::layout::scratch("sidebar"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
            cx.set_reduce_motion(true);
        });
        let ws = Workspace { id: 1, label: "fix".into(), repo: "/a".into(), root: "/a".into(), kind: Kind::Isolated, phase, worktree: None };
        let model = cx.update(|cx| cx.new(|_| Model { workspaces: vec![ws], current: Some(1), link: None, connected: true, upgraded: false, pending: None }));
        let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        cx.update(|cx| gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model, cx))).unwrap()).0
    }

    #[gpui_kit::test]
    fn a_workspace_being_created_says_so(cx: &mut TestAppContext) {
        let handle = open(cx, Phase::Creating { pid: 1 });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("status-1").label(), Some("creating"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_click_on_setup_failed_opens_the_log(cx: &mut TestAppContext) {
        let log = std::env::temp_dir().join(format!("pulpo-desktop-sidebar-{}.log", std::process::id()));
        std::fs::write(&log, "npm ERR! boom\n").unwrap();
        let handle = open(cx, Phase::SetupFailed { log });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("status-1", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("log").label(), Some("npm ERR! boom"));
        })
        .unwrap();
    }
}
