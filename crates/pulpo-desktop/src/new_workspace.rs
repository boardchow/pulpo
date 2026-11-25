use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::select::{Select, SelectItem, SelectState, SearchableVec};
use gpui_kit::component::{ActiveTheme as _, IndexPath, WindowExt as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, AppContext as _, Context, Entity, InteractiveElement as _, StatefulInteractiveElement as _, IntoElement, ParentElement as _, Render, Role, SharedString, Styled as _, TestSupportExt as _, Window, div, px};
use pulpo_server::proto::ToServer;
use pulpo_server::{projects, repos};

use crate::model::{Model, NOT_CONNECTED};

#[derive(Clone)]
struct Repo {
    path: PathBuf,
    title: SharedString,
}

impl Repo {
    fn new(path: PathBuf, home: &Path) -> Self {
        let title = match path.strip_prefix(home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        };
        Self { path, title: title.into() }
    }
}

impl SelectItem for Repo {
    type Value = PathBuf;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &PathBuf {
        &self.path
    }
}

struct Form {
    model: Entity<Model>,
    repo: Entity<SelectState<SearchableVec<Repo>>>,
    name: Entity<InputState>,
    branch: Entity<InputState>,
    repos: Vec<Repo>,
    home: PathBuf,
    isolated: bool,
    error: Option<(&'static str, &'static str)>,
}

impl Form {
    fn new(model: Entity<Model>, home: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let current = model.read(cx).current().map(|w| w.repo.clone());
        let mut paths: Vec<PathBuf> = current.into_iter().chain(projects::registered()).collect();
        let mut seen = Vec::new();
        paths.retain(|p| !seen.contains(p) && {
            seen.push(p.clone());
            true
        });
        let repos: Vec<Repo> = paths.into_iter().map(|p| Repo::new(p, &home)).collect();
        let first = (!repos.is_empty()).then(|| IndexPath::new(0));
        let repo = cx.new(|cx| SelectState::new(SearchableVec::new(repos.clone()), first, window, cx).searchable(true));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("fix-login"));
        let branch = cx.new(|cx| InputState::new(window, cx).placeholder("optional, defaults to <user>/<name>"));
        let discover_home = home.clone();
        cx.spawn_in(window, async move |this, cx| {
            let found = cx.background_spawn(async move { repos::discover(&discover_home) }).await;
            this.update_in(cx, |form, window, cx| form.add_discovered(found, window, cx)).ok();
        })
        .detach();
        Self { model, repo, name, branch, repos, home, isolated: true, error: None }
    }

    fn add_discovered(&mut self, found: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        for path in found {
            if !self.repos.iter().any(|r| r.path == path) {
                self.repos.push(Repo::new(path, &self.home));
            }
        }
        let items = SearchableVec::new(self.repos.clone());
        self.repo.update(cx, |state, cx| state.set_items(items, window, cx));
    }

    fn submit(&mut self, cx: &mut Context<Self>) -> bool {
        let repo = self.repo.read(cx).selected_value().cloned();
        let name = self.name.read(cx).value().trim().to_string();
        let branch = self.branch.read(cx).value().trim().to_string();
        let result = match repo {
            None => Err(("repo-error", "Pick a repository.")),
            Some(_) if self.isolated && name.is_empty() => Err(("name-error", "Name the workspace.")),
            Some(repo) => match &self.model.read(cx).link {
                None => Err(("form-error", NOT_CONNECTED)),
                Some(link) => {
                    let (message, label) = if self.isolated {
                        (ToServer::Create { repo: repo.clone(), name: name.clone(), branch: (!branch.is_empty()).then_some(branch), isolated: true }, name)
                    } else {
                        let label = repo.file_name().unwrap_or_default().to_string_lossy().into_owned();
                        (ToServer::Create { repo: repo.clone(), name: String::new(), branch: None, isolated: false }, label)
                    };
                    link.send(&message);
                    Ok((repo, label))
                }
            },
        };
        match result {
            Ok(pending) => {
                self.model.update(cx, |m, _| m.pending = Some(pending));
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
        cx.notify();
        self.error.is_none()
    }

    fn error(&self, id: &'static str, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let (_, message) = self.error.filter(|(error, _)| *error == id)?;
        Some(div().id(id).role(Role::Status).test_support().aria_label(message).text_sm().text_color(cx.theme().danger).child(message))
    }
}

fn field(label: &'static str, cx: &App) -> gpui_kit::Div {
    v_flex().gap_1().child(div().text_sm().text_color(cx.theme().muted_foreground).child(label))
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let isolated = self.isolated;
        v_flex()
            .gap_4()
            .child(field("Repository", cx).child(Select::new(&self.repo).id("repo").placeholder("Pick a repository")).children(self.error("repo-error", cx)))
            .child(
                field("Kind", cx).child(
                    RadioGroup::horizontal("kind")
                        .children(["Isolated", "In the repo folder"])
                        .selected_index(Some(if isolated { 0 } else { 1 }))
                        .on_change(cx.listener(|form, ix: &usize, _, cx| {
                            form.isolated = *ix == 0;
                            cx.notify();
                        })),
                ),
            )
            .when(isolated, |el| {
                el.child(field("Name", cx).child(Input::new(&self.name).id("name")).children(self.error("name-error", cx)))
                    .child(field("Branch", cx).child(Input::new(&self.branch).id("branch")))
            })
            .children(self.error("form-error", cx))
    }
}

pub fn open(model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    open_from(model, home, window, cx);
}

fn open_from(model: Entity<Model>, home: PathBuf, window: &mut Window, cx: &mut App) {
    let form = cx.new(|cx| Form::new(model, home, window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        let ok = form.clone();
        dialog
            .title("New workspace")
            .w(px(480.))
            .child(form.clone())
            .on_ok(move |_, _, cx| ok.update(cx, |form, cx| form.submit(cx)))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("cancel").label("Cancel")))
                    .child(DialogAction::new().child(Button::new("create").primary().label("Create"))),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, Point, TestAppContext, WindowBounds, WindowOptions, size};
    use pulpo_server::client;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    fn open_dialog(cx: &mut TestAppContext, repos: &[&str], connected: bool) -> (gpui_kit::AnyWindowHandle, Arc<Mutex<Vec<ToServer>>>, Entity<Model>) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!("pulpo-desktop-new-workspace-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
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
        let model = cx.update(|cx| cx.new(|_| Model { workspaces: vec![], current: None, link: connected.then_some(link), connected, upgraded: false, pending: None }));
        let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let (handle, _) = cx.update(|cx| gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model.clone(), cx))).unwrap());
        cx.update_window(handle, |_, window, cx| {
            open_from(model.clone(), root, window, cx);
            window.render_frame(cx);
        })
        .unwrap();
        (handle, sent, model)
    }

    #[gpui_kit::test]
    fn creates_an_isolated_workspace_from_the_dialog(cx: &mut TestAppContext) {
        let (handle, sent, model) = open_dialog(cx, &["/code/shop"], true);
        cx.update_window(handle, |_, window, cx| {
            window.click("name", cx);
            window.input("fix-login", cx);
            window.click("create", cx);
        })
        .unwrap();
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Create { repo: "/code/shop".into(), name: "fix-login".into(), branch: None, isolated: true }));
        assert_eq!(model.read_with(cx, |m, _| m.pending.clone()), Some(("/code/shop".into(), "fix-login".into())));
    }

    #[gpui_kit::test]
    fn refuses_an_isolated_workspace_without_a_name(cx: &mut TestAppContext) {
        let (handle, sent, _) = open_dialog(cx, &["/code/shop"], true);
        cx.update_window(handle, |_, window, cx| {
            window.click("create", cx);
            assert_eq!(window.find("name-error").label(), Some("Name the workspace."));
        })
        .unwrap();
        assert!(sent.lock().unwrap().is_empty());
    }

    #[gpui_kit::test]
    fn creates_a_folder_workspace_without_a_name(cx: &mut TestAppContext) {
        let (handle, sent, model) = open_dialog(cx, &["/code/shop"], true);
        cx.update_window(handle, |_, window, cx| {
            window.within("kind").click(1usize, cx);
            assert!(window.try_find("name").is_none());
            window.click("create", cx);
        })
        .unwrap();
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Create { repo: "/code/shop".into(), name: String::new(), branch: None, isolated: false }));
        assert_eq!(model.read_with(cx, |m, _| m.pending.clone()), Some(("/code/shop".into(), "shop".into())));
    }

    #[gpui_kit::test]
    fn refuses_to_create_without_a_repository(cx: &mut TestAppContext) {
        let (handle, sent, _) = open_dialog(cx, &[], true);
        cx.update_window(handle, |_, window, cx| {
            window.click("create", cx);
            assert_eq!(window.find("repo-error").label(), Some("Pick a repository."));
        })
        .unwrap();
        assert!(sent.lock().unwrap().is_empty());
    }

    #[gpui_kit::test]
    fn refuses_to_create_when_not_connected(cx: &mut TestAppContext) {
        let (handle, sent, _) = open_dialog(cx, &["/code/shop"], false);
        cx.update_window(handle, |_, window, cx| {
            window.click("name", cx);
            window.input("fix-login", cx);
            window.click("create", cx);
            assert_eq!(window.find("form-error").label(), Some(NOT_CONNECTED));
        })
        .unwrap();
        assert!(sent.lock().unwrap().is_empty());
    }
}
