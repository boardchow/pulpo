use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, StyledExt as _, TitleBar, h_flex, h_resizable, resizable_panel, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window, div, px, rgb, svg};

use crate::keys::{NewWorkspace, NextWorkspace, PreviousWorkspace, SelectWorkspace};
use crate::layout::{self, Layout};
use crate::model::Model;
use crate::new_workspace;
use crate::sidebar::{self, repo_name};

const TABS: [(&str, &str); 3] = [("Changes", "Arrives in slice 4"), ("Files", "Arrives in slice 5"), ("Terminal", "Arrives in slice 2")];

pub struct Shell {
    model: Entity<Model>,
    tab: usize,
    layout: Layout,
    focus: FocusHandle,
}

impl Shell {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |this, model, cx| {
            let current = model.read(cx).current;
            if current != this.layout.current {
                this.layout.current = current;
                layout::save(&this.layout);
            }
            cx.notify();
        })
        .detach();
        Self { model, tab: 0, layout: layout::load(), focus: cx.focus_handle() }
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
    v_flex().size_full().items_center().justify_center().text_sm().text_color(cx.theme().muted_foreground).child(text.into())
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let muted = cx.theme().muted_foreground;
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
                    h_flex().p_2().border_b_1().border_color(cx.theme().border).child(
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
                .child(resizable_panel().size(size(0).unwrap_or(px(220.))).fixed().child(sidebar::render(&self.model, cx)))
                .child(resizable_panel().when_some(size(1), |panel, size| panel.size(size)).child(placeholder("Chat arrives in slice 3", cx)))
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
            .child(TitleBar::new().child(title))
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext as _, Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px, size};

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
}
