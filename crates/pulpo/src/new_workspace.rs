use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, IndexPath, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    PathPromptOptions, TestSupportExt as _, Window, div, px, rgb, svg,
};
use pulpo_server::proto::ToServer;
use pulpo_server::{projects, worktree};

use crate::model::{Model, NOT_CONNECTED};
use crate::theme;

#[derive(Clone)]
struct Repo {
    path: PathBuf,
    name: SharedString,
    folder: SharedString,
}

impl Repo {
    fn new(path: PathBuf, home: &Path) -> Self {
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let parent = path.parent().unwrap_or(&path);
        let folder = match parent.strip_prefix(home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => parent.display().to_string(),
        };
        Self { path, name: name.into(), folder: folder.into() }
    }
}

/// The New workspace page, shown in place of the chat and the panel.
pub struct Form {
    model: Entity<Model>,
    name: Entity<InputState>,
    branch: Entity<InputState>,
    repos: Vec<Repo>,
    selected: Option<usize>,
    home: PathBuf,
    isolated: bool,
    agent: Option<(Vec<String>, Entity<SelectState<Vec<String>>>)>,
    error: Option<(&'static str, &'static str)>,
    focus: FocusHandle,
    note: Option<(u64, u64)>,
}

impl Form {
    pub fn new(model: Entity<Model>, home: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let current = model.read(cx).current().map(|w| w.repo.clone());
        let mut paths: Vec<PathBuf> = current.into_iter().chain(projects::registered()).collect();
        let mut seen = Vec::new();
        paths.retain(|p| !seen.contains(p) && {
            seen.push(p.clone());
            true
        });
        let repos: Vec<Repo> = paths.into_iter().take(RECENT).map(|p| Repo::new(p, &home)).collect();
        let selected = (!repos.is_empty()).then_some(0);
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("fix-login"));
        let branch = cx.new(|cx| InputState::new(window, cx).placeholder("optional, defaults to <user>/<name>"));
        let (note, named) = model.update(cx, |m, _| {
            let note = m.from_note.take();
            (note, note.and_then(|(ws, id)| m.notes.get(&ws)?.iter().find(|n| n.id == id)).map(|n| name_from(&n.text)))
        });
        if let Some(named) = named {
            name.update(cx, |name, cx| name.set_value(named, window, cx));
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { model, name, branch, repos, selected, home, isolated: note.is_some(), agent: None, error: None, focus, note }
    }

    fn open_folder(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Open".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update(cx, |form, cx| form.pick(path, cx)).ok();
        })
        .detach();
    }

    fn pick(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.repos.retain(|r| r.path != path);
        self.repos.insert(0, Repo::new(path, &self.home));
        self.repos.truncate(RECENT);
        self.selected = Some(0);
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let repo = self.selected.and_then(|ix| self.repos.get(ix)).map(|r| r.path.clone());
        let name = self.name.read(cx).value().trim().to_string();
        let branch = self.branch.read(cx).value().trim().to_string();
        let agent = self.agent.as_ref().and_then(|(_, select)| select.read(cx).selected_value().cloned());
        let result = match repo {
            None => Err(("repo-error", "Pick a repository.")),
            Some(_) if self.isolated && name.is_empty() => Err(("name-error", "Name the workspace.")),
            Some(repo) => match &self.model.read(cx).link {
                None => Err(("form-error", NOT_CONNECTED)),
                Some(link) => {
                    let (message, label) = if self.isolated {
                        (ToServer::Create { repo: repo.clone(), name: name.clone(), branch: (!branch.is_empty()).then_some(branch), isolated: true, agent: agent.clone() }, name)
                    } else {
                        let label = repo.file_name().unwrap_or_default().to_string_lossy().into_owned();
                        (ToServer::Create { repo: repo.clone(), name: String::new(), branch: None, isolated: false, agent }, label)
                    };
                    link.send(&message);
                    Ok((repo, label, self.note.take()))
                }
            },
        };
        match result {
            Ok(pending) => {
                self.error = None;
                self.model.update(cx, |m, cx| {
                    (m.pending, m.new_workspace) = (Some(pending), false);
                    cx.notify();
                });
            }
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "enter" => self.submit(cx),
            "escape" => close(&self.model, cx),
            _ => {}
        }
    }

    fn error(&self, id: &'static str, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let (_, message) = self.error.filter(|(error, _)| *error == id)?;
        Some(div().id(id).role(Role::Status).test_support().aria_label(message).px_3().pb_2().text_size(theme::text()).text_color(cx.theme().danger).child(message))
    }
}

fn field(label: &'static str, cx: &App) -> gpui_kit::Div {
    v_flex().gap_1().child(div().text_size(theme::text()).text_color(cx.theme().muted_foreground).child(label))
}

impl Render for Form {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let agents = &self.model.read(cx).agents;
        if self.agent.as_ref().map(|(shown, _)| shown) != Some(agents) {
            let agents = agents.clone();
            self.agent = Some((agents.clone(), cx.new(|cx| SelectState::new(agents, Some(IndexPath::new(0)), window, cx))));
        }
        let theme = cx.theme();
        let (muted, hover, border) = (theme.muted_foreground, theme.accent, theme.border);
        let isolated = self.isolated;
        let rows = self.repos.iter().enumerate().map(|(ix, repo)| {
            let selected = self.selected == Some(ix);
            h_flex()
                .id(SharedString::from(format!("repo-{ix}")))
                .test_support()
                .role(Role::ListBoxOption)
                .aria_label(repo.name.clone())
                .aria_selected(selected)
                .flex_shrink_0()
                .h(ROW)
                .px_3()
                .gap_2()
                .rounded(px(6.))
                .hover(move |el| el.bg(hover))
                .cursor_pointer()
                .on_click(cx.listener(move |form, _, _, cx| {
                    form.selected = Some(ix);
                    cx.notify();
                }))
                .child(Icon::new(IconName::Folder).size(theme::icon_size()).text_color(muted))
                .child(div().flex_shrink_0().child(repo.name.clone()))
                .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(muted).child(repo.folder.clone()))
                .when(selected, |el| el.child(Icon::new(IconName::Check).size(theme::icon_size())))
        });
        let open = h_flex()
            .id("open-folder")
            .test_support()
            .role(Role::Button)
            .aria_label("Open folder")
            .h(ROW)
            .px_3()
            .gap_2()
            .rounded(px(6.))
            .text_color(muted)
            .hover(move |el| el.bg(hover))
            .cursor_pointer()
            .on_click(cx.listener(|form, _, _, cx| form.open_folder(cx)))
            .child(Icon::new(IconName::FolderOpen).size(theme::icon_size()))
            .child("Open folder\u{2026}");
        v_flex()
            .id("new-workspace-page")
            .test_support()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .text_size(theme::text())
            .child(svg().path("pulpo.svg").w(px(96.)).h(px(60.)).mb_4().text_color(rgb(0x8FA4FF)))
            .child(
                v_flex()
                    .w(px(480.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(border)
                    .bg(theme.popover)
                    .child(v_flex().id("repos").p_1().children(rows).child(open))
                    .children(self.error("repo-error", cx))
                    .when(isolated, |el| {
                        el.child(
                            v_flex()
                                .px_3()
                                .py_3()
                                .gap_3()
                                .border_t_1()
                                .border_color(border)
                                .child(field("Name", cx).child(Input::new(&self.name).id("name").cursor_text()))
                                .children(self.error("name-error", cx))
                                .child(field("Branch", cx).child(Input::new(&self.branch).id("branch").cursor_text())),
                        )
                    })
                    .when_some(self.agent.as_ref().filter(|(agents, _)| agents.len() > 1), |el, (_, select)| {
                        el.child(
                            h_flex()
                                .px_3()
                                .py_2()
                                .justify_between()
                                .border_t_1()
                                .border_color(border)
                                .child(div().text_color(muted).child("Agent"))
                                .child(Select::new(select).id("agent").w(px(200.))),
                        )
                    })
                    .child(
                        h_flex()
                            .px_3()
                            .py_2()
                            .justify_between()
                            .border_t_1()
                            .border_color(border)
                            .child(Switch::new("isolated").label("Isolated").checked(isolated).on_change(cx.listener(|form, checked: &bool, window, cx| {
                                form.isolated = *checked;
                                if form.isolated {
                                    form.name.update(cx, |name, cx| name.focus(window, cx));
                                }
                                cx.notify();
                            })))
                            .child(Button::new("create").primary().cursor_pointer().label("Create").on_click(cx.listener(|form, _, _, cx| form.submit(cx)))),
                    ),
            )
            .children(self.error("form-error", cx))
    }
}

fn name_from(note: &str) -> String {
    let line = note.lines().map(worktree::slug).find(|slug| !slug.is_empty()).unwrap_or_default();
    line.split('-').take(5).collect::<Vec<_>>().join("-")
}

const ROW: gpui_kit::Pixels = px(36.);
const RECENT: usize = 5;

pub fn open(model: &Entity<Model>, cx: &mut App) {
    model.update(cx, |m, cx| {
        m.new_workspace = true;
        cx.notify();
    });
}

/// Back to the workspace on screen; with none there is nothing else to show.
pub fn close(model: &Entity<Model>, cx: &mut App) {
    model.update(cx, |m, cx| {
        if !m.workspaces.is_empty() {
            m.new_workspace = false;
            cx.notify();
        }
    });
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, Point, TestAppContext, WindowBounds, WindowOptions, size};
    use pulpo_server::client;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    fn open_page(cx: &mut TestAppContext, repos: &[&str], connected: bool) -> (gpui_kit::AnyWindowHandle, Arc<Mutex<Vec<ToServer>>>, Entity<Model>) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!("pulpo-new-workspace-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        pulpo_server::paths::use_test_root(&root);
        for repo in repos.iter().rev() {
            projects::register(Path::new(repo));
        }
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
            cx.set_reduce_motion(true);
        });
        let (link, sent) = client::recorder();
        let model = cx.update(|cx| cx.new(|_| Model { workspaces: vec![], current: None, link: connected.then_some(link), connected, upgraded: false, pending: None, ..Default::default() }));
        let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let (handle, _) = cx.update(|cx| gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model.clone(), cx))).unwrap());
        cx.update(|cx| open(&model, cx));
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        (handle, sent, model)
    }

    #[gpui_kit::test]
    fn creates_an_isolated_workspace_from_the_page(cx: &mut TestAppContext) {
        let (handle, sent, model) = open_page(cx, &["/code/shop"], true);
        cx.update_window(handle, |_, window, cx| {
            window.click("isolated", cx);
            window.render_frame(cx);
            window.click("name", cx);
            window.input("fix-login", cx);
            window.click("create", cx);
        })
        .unwrap();
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Create { repo: "/code/shop".into(), name: "fix-login".into(), branch: None, isolated: true, agent: None }));
        assert_eq!(model.read_with(cx, |m, _| (m.pending.clone(), m.new_workspace)), (Some(("/code/shop".into(), "fix-login".into(), None)), false));
    }

    #[gpui_kit::test]
    fn a_note_makes_an_isolated_workspace_named_after_it(cx: &mut TestAppContext) {
        let (handle, sent, model) = open_page(cx, &["/code/shop"], true);
        let note = pulpo_server::chats::Note { id: 7, text: "- [ ] Ship the login fix before the demo\nfor the client".into(), images: Default::default(), in_prompt: false };
        model.update(cx, |m, cx| {
            (m.workspaces, m.current, m.new_workspace) = (vec![crate::model::tests::ws(1, "/code/shop")], Some(1), false);
            m.notes.insert(1, vec![note]);
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
        model.update(cx, |m, cx| {
            (m.from_note, m.new_workspace) = (Some((1, 7)), true);
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("isolated").checked(), Some(true));
            window.click("create", cx);
        })
        .unwrap();
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Create { repo: "/code/shop".into(), name: "ship-the-login-fix-before".into(), branch: None, isolated: true, agent: None }));
        assert_eq!(model.read_with(cx, |m, _| (m.from_note, m.pending.clone())), (None, Some(("/code/shop".into(), "ship-the-login-fix-before".into(), Some((1, 7))))));
    }

    #[gpui_kit::test]
    fn lists_the_five_most_recent_and_a_picked_folder_goes_first(cx: &mut TestAppContext) {
        let recent = ["/code/a", "/code/b", "/code/c", "/code/d", "/code/e", "/code/f"];
        let (handle, _, model) = open_page(cx, &recent, true);
        cx.update_window(handle, |_, window, _| {
            assert!(window.try_find("repo-4").is_some() && window.try_find("repo-5").is_none());
            assert!(window.try_find("open-folder").is_some());
        })
        .unwrap();
        let form = cx.update_window(handle, |_, window, cx| cx.new(|cx| Form::new(model.clone(), "/".into(), window, cx))).unwrap();
        form.update(cx, |form, cx| form.pick("/elsewhere/new".into(), cx));
        let first = form.read_with(cx, |form, _| (form.repos[0].path.clone(), form.repos.len(), form.selected));
        assert_eq!(first, ("/elsewhere/new".into(), 5, Some(0)));
    }

    #[gpui_kit::test]
    fn enter_in_the_name_field_creates_once(cx: &mut TestAppContext) {
        let (handle, sent, _) = open_page(cx, &["/code/shop"], true);
        cx.update_window(handle, |_, window, cx| {
            window.click("isolated", cx);
            window.render_frame(cx);
            window.click("name", cx);
            window.input("fix-login", cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(sent.lock().unwrap().iter().filter(|m| matches!(m, ToServer::Create { .. })).count(), 1);
    }

    #[gpui_kit::test]
    fn picks_the_repository_from_the_list(cx: &mut TestAppContext) {
        let (handle, sent, _) = open_page(cx, &["/code/shop", "/code/blog"], true);
        cx.update_window(handle, |_, window, cx| {
            assert_eq!((window.find("repo-0").selected(), window.find("repo-1").selected()), (Some(true), Some(false)));
            window.click("repo-1", cx);
            window.render_frame(cx);
            assert_eq!(window.find("repo-1").selected(), Some(true));
            window.click("create", cx);
        })
        .unwrap();
        assert!(matches!(sent.lock().unwrap().last(), Some(ToServer::Create { repo, isolated: false, .. }) if repo == Path::new("/code/blog")));
    }

    #[gpui_kit::test]
    fn the_page_takes_the_main_area_and_escape_leaves_it(cx: &mut TestAppContext) {
        let (handle, _, model) = open_page(cx, &["/code/shop"], true);
        model.update(cx, |m, _| m.workspaces = vec![crate::model::tests::ws(1, "/code/shop")]);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("new-workspace-page").is_some() && window.try_find("panel-header").is_none());
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.try_find("new-workspace-page").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn refuses_an_isolated_workspace_without_a_name(cx: &mut TestAppContext) {
        let (handle, sent, _) = open_page(cx, &["/code/shop"], true);
        cx.update_window(handle, |_, window, cx| {
            window.click("isolated", cx);
            window.render_frame(cx);
            window.click("create", cx);
            assert_eq!(window.find("name-error").label(), Some("Name the workspace."));
        })
        .unwrap();
        assert!(!sent.lock().unwrap().iter().any(|m| matches!(m, ToServer::Create { .. })));
    }

    #[gpui_kit::test]
    fn creates_a_folder_workspace_by_default(cx: &mut TestAppContext) {
        let (handle, sent, model) = open_page(cx, &["/code/shop"], true);
        cx.update_window(handle, |_, window, cx| {
            assert!(window.try_find("name").is_none() && window.try_find("branch").is_none());
            assert_eq!(window.find("isolated").checked(), Some(false));
            window.click("create", cx);
        })
        .unwrap();
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Create { repo: "/code/shop".into(), name: String::new(), branch: None, isolated: false, agent: None }));
        assert_eq!(model.read_with(cx, |m, _| m.pending.clone()), Some(("/code/shop".into(), "shop".into(), None)));
    }

    #[gpui_kit::test]
    fn creates_with_the_chosen_agent(cx: &mut TestAppContext) {
        let (handle, sent, model) = open_page(cx, &["/code/shop"], true);
        model.update(cx, |m, cx| {
            m.agents = vec!["Claude".into(), "Other".into()];
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.within("agent").click("input", cx);
            window.press("down", cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.click("create", cx)).unwrap();
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Create { repo: "/code/shop".into(), name: String::new(), branch: None, isolated: false, agent: Some("Other".into()) }));

        let (handle, sent, model) = open_page(cx, &["/code/shop"], true);
        model.update(cx, |m, cx| {
            m.agents = vec!["Claude".into()];
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("agent").is_none());
            window.click("create", cx);
        })
        .unwrap();
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Create { repo: "/code/shop".into(), name: String::new(), branch: None, isolated: false, agent: Some("Claude".into()) }));
    }

    #[gpui_kit::test]
    fn refuses_to_create_without_a_repository(cx: &mut TestAppContext) {
        let (handle, sent, _) = open_page(cx, &[], true);
        cx.update_window(handle, |_, window, cx| {
            window.click("create", cx);
            assert_eq!(window.find("repo-error").label(), Some("Pick a repository."));
        })
        .unwrap();
        assert!(!sent.lock().unwrap().iter().any(|m| matches!(m, ToServer::Create { .. })));
    }

    #[gpui_kit::test]
    fn refuses_to_create_when_not_connected(cx: &mut TestAppContext) {
        let (handle, sent, _) = open_page(cx, &["/code/shop"], false);
        cx.update_window(handle, |_, window, cx| {
            window.click("create", cx);
            assert_eq!(window.find("form-error").label(), Some(NOT_CONNECTED));
        })
        .unwrap();
        assert!(!sent.lock().unwrap().iter().any(|m| matches!(m, ToServer::Create { .. })));
    }
}
