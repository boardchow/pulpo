use std::path::Path;

use gpui_kit::component::button::Button;
use gpui_kit::component::sidebar::{Sidebar, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, Entity, ParentElement as _, SharedString, Styled as _, div};
use pulpo_server::workspaces::{Kind, Phase};

use crate::model::Model;
use crate::new_workspace;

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
                let status = match ws.phase {
                    Phase::Ready => None,
                    Phase::SettingUp { .. } => Some(("setting up", false)),
                    Phase::SetupFailed { .. } => Some(("setup failed", true)),
                    Phase::Removing { .. } => Some(("removing", false)),
                    Phase::RemoveFailed { .. } => Some(("remove failed", true)),
                };
                let model = model.clone();
                SidebarMenuItem::new(ws.label.clone())
                    .active(m.current == Some(id))
                    .on_click(move |_, _, cx| {
                        model.update(cx, |m, cx| {
                            m.current = Some(id);
                            cx.notify();
                        })
                    })
                    .suffix(move |_, cx| {
                        h_flex()
                            .gap_1()
                            .when_some(status, |el, (text, failed)| {
                                el.child(div().text_xs().text_color(if failed { cx.theme().danger } else { cx.theme().muted_foreground }).child(text))
                            })
                            .when(folder, |el| el.child(Tag::secondary().xsmall().child("folder")))
                    })
            })))
        }))
}
