use std::cell::Cell;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, v_flex};
use gpui_kit::{App, AppContext as _, Entity, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div, px};
use pulpo_server::proto::ToServer;
use pulpo_server::workspaces::{Kind, Workspace};
use pulpo_server::worktree::{self, Worktree};

use crate::model::{Model, NOT_CONNECTED};

/// Keeps the dialog open, saying so, while there's no server to send to.
fn send(model: &Entity<Model>, message: ToServer, offline: &Rc<Cell<bool>>, window: &mut Window, cx: &App) -> bool {
    let Some(link) = &model.read(cx).link else {
        offline.set(true);
        window.refresh();
        return false;
    };
    link.send(&message);
    true
}

fn not_connected(offline: &Rc<Cell<bool>>, cx: &App) -> Option<impl IntoElement + use<>> {
    offline.get().then(|| div().id("not-connected").test_support().aria_label(NOT_CONNECTED).text_sm().text_color(cx.theme().danger).child(NOT_CONNECTED))
}

fn run(mut command: Command) {
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

fn finder_command(root: &Path) -> Command {
    let mut command = Command::new("open");
    command.arg(root);
    command
}

pub fn rename(ws: &Workspace, model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let id = ws.id;
    let input = cx.new(|cx| InputState::new(window, cx).default_value(ws.label.clone()));
    let focus = input.clone();
    let offline = Rc::new(Cell::new(false));
    window.open_dialog(cx, move |dialog, _, cx| {
        let (ok, model, field, sent) = (input.clone(), model.clone(), input.clone(), offline.clone());
        dialog
            .title(crate::theme::dialog_title("Rename workspace"))
            .centered()
            .w(px(420.))
            .child(Input::new(&field).id("rename-input").cursor_text())
            .children(not_connected(&offline, cx))
            .on_ok(move |_, window, cx| {
                let label = ok.read(cx).value().trim().to_string();
                label.is_empty() || send(&model, ToServer::Rename { id, label }, &sent, window, cx)
            })
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("rename-cancel").cursor_pointer().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("rename-ok").cursor_pointer().primary().label("Rename"))),
            )
    });
    window.defer(cx, move |window, cx| window.focus(&focus.focus_handle(cx), cx));
}

pub fn open_in_finder(ws: &Workspace) {
    run(finder_command(&ws.root));
}

pub fn delete(ws: &Workspace, model: Entity<Model>, unsaved: Option<String>, window: &mut Window, cx: &mut App) {
    let (id, label, folder) = (ws.id, ws.label.clone(), ws.kind == Kind::Folder);
    let worktree: Option<Worktree> = ws.worktree.clone().filter(|_| !folder);
    window.spawn(cx, async move |cx| {
        let (lost, kept) = match worktree {
            Some(wt) => cx.background_spawn(async move { (worktree::unsaved(&wt), worktree::kept_branch(&wt)) }).await,
            None => (Vec::new(), None),
        };
        let mut lines = lost;
        lines.extend(unsaved.map(|name| format!("{name} has unsaved changes.")));
        lines.extend(kept.map(|branch| format!("The branch {branch} is kept.")));
        lines.push(if folder { "Its folder stays." } else { "Its containers and database are removed." }.into());
        cx.update(|window, cx| open_delete_dialog(id, label, lines, model, window, cx)).ok();
    })
    .detach();
}

fn open_delete_dialog(id: u64, label: String, lines: Vec<String>, model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let offline = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (model, sent) = (model.clone(), offline.clone());
        let text: SharedString = lines.join("\n").into();
        alert
            .title(crate::theme::dialog_title(format!("Delete {label}?")))
            .centered()
            .child(v_flex().id("delete-body").test_support().aria_label(text.clone()).gap_1().text_sm().text_color(cx.theme().muted_foreground).children(lines.iter().map(|line| div().child(line.clone()))))
            .children(not_connected(&offline, cx))
            .on_ok(move |_, window, cx| send(&model, ToServer::Delete { id }, &sent, window, cx))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("cancel-delete").cursor_pointer().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("confirm-delete").cursor_pointer().danger().label("Delete"))),
            )
    });
}

pub fn reset_chat(workspace: u64, model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let offline = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (model, sent) = (model.clone(), offline.clone());
        alert
            .title(crate::theme::dialog_title("Reset the conversation?"))
            .centered()
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child("The agent starts over on a new session, without the messages so far."))
            .children(not_connected(&offline, cx))
            .on_ok(move |_, window, cx| send(&model, ToServer::NewSession { workspace }, &sent, window, cx))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("cancel-reset").cursor_pointer().label("Cancel")))
                    .child(DialogAction::new().child(Button::new("confirm-reset").cursor_pointer().danger().label("Reset"))),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, Point, TestAppContext, WindowBounds, WindowOptions, size};
    use pulpo_server::client;
    use pulpo_server::workspaces::Phase;
    use std::ffi::OsStr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[test]
    fn reaps_what_it_runs() {
        run(Command::new("/usr/bin/true"));
        let me = std::process::id().to_string();
        let zombie = || {
            let ps = Command::new("ps").args(["-axo", "ppid=,stat="]).output().unwrap();
            String::from_utf8_lossy(&ps.stdout).lines().any(|l| matches!(l.split_whitespace().collect::<Vec<_>>()[..], [ppid, stat] if ppid == me && stat.starts_with('Z')))
        };
        std::thread::sleep(std::time::Duration::from_millis(300));
        let started = std::time::Instant::now();
        while zombie() {
            assert!(started.elapsed() < std::time::Duration::from_secs(3), "a child was never reaped");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("pulpo-desktop-{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "init.defaultBranch=main"]).args(args).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn dirty_repo() -> PathBuf {
        let dir = temp_dir("repo");
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "first"]);
        std::fs::write(dir.join("b.txt"), "b").unwrap();
        dir
    }

    fn isolated(id: u64, root: &Path) -> Workspace {
        let worktree = Worktree { name: "fix".into(), repo: root.into(), root: root.into(), ..Worktree::default() };
        Workspace { id, label: "Fix login".into(), repo: root.into(), root: root.into(), kind: Kind::Isolated, phase: Phase::Ready, worktree: Some(worktree) }
    }

    fn open(cx: &mut TestAppContext) -> (gpui_kit::AnyWindowHandle, Entity<Model>, Arc<Mutex<Vec<ToServer>>>) {
        pulpo_server::paths::use_test_root(&temp_dir("state"));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply(cx);
        });
        let (link, sent) = client::recorder();
        let model = cx.update(|cx| cx.new(|_| Model { workspaces: vec![], current: None, link: Some(link), connected: true, upgraded: false, pending: None, ..Default::default() }));
        let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let (handle, _) = cx.update(|cx| gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model.clone(), cx))).unwrap());
        (handle, model, sent)
    }

    #[gpui_kit::test]
    fn deleting_warns_about_what_would_be_lost(cx: &mut TestAppContext) {
        let (handle, model, sent) = open(cx);
        let ws = isolated(7, &dirty_repo());
        cx.update_window(handle, |_, window, cx| delete(&ws, model, None, window, cx)).unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let body = window.find("delete-body").label().unwrap().to_string();
            assert!(body.contains("1 uncommitted change") && body.ends_with("\nIts containers and database are removed."), "{body}");
            window.click("confirm-delete", cx);
        })
        .unwrap();
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Delete { id: 7 }));
    }

    #[gpui_kit::test]
    fn deleting_a_folder_workspace_says_its_folder_stays(cx: &mut TestAppContext) {
        let (handle, model, _) = open(cx);
        let mut ws = isolated(8, &dirty_repo());
        ws.kind = Kind::Folder;
        cx.update_window(handle, |_, window, cx| delete(&ws, model, None, window, cx)).unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("delete-body").label(), Some("Its folder stays."));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn renaming_sends_the_new_label(cx: &mut TestAppContext) {
        let (handle, model, sent) = open(cx);
        let ws = isolated(3, Path::new("/code/shop"));
        cx.update_window(handle, |_, window, cx| {
            rename(&ws, model, window, cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("cmd-a", cx);
            window.input("Login bug", cx);
            window.click("rename-ok", cx);
        })
        .unwrap();
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Rename { id: 3, label: "Login bug".into() }));
    }

    fn disconnected(cx: &mut TestAppContext, open_dialog: impl FnOnce(Entity<Model>, &mut Window, &mut App), ok: &'static str) {
        let (handle, model, sent) = open(cx);
        cx.update(|cx| model.update(cx, |m, _| m.link = None));
        cx.update_window(handle, |_, window, cx| {
            open_dialog(model, window, cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(ok, cx);
            window.render_frame(cx);
            assert_eq!(window.find("not-connected").label(), Some(crate::model::NOT_CONNECTED));
            assert!(window.try_find(ok).is_some());
        })
        .unwrap();
        assert!(sent.lock().unwrap().is_empty());
    }

    #[gpui_kit::test]
    fn renaming_while_disconnected_says_so_and_stays_open(cx: &mut TestAppContext) {
        disconnected(cx, |model, window, cx| rename(&isolated(3, Path::new("/code/shop")), model, window, cx), "rename-ok");
    }

    #[gpui_kit::test]
    fn deleting_while_disconnected_says_so_and_stays_open(cx: &mut TestAppContext) {
        disconnected(cx, |model, window, cx| open_delete_dialog(5, "Fix login".into(), vec![], model, window, cx), "confirm-delete");
    }

    #[gpui_kit::test]
    fn resetting_the_conversation_asks_first(cx: &mut TestAppContext) {
        let (handle, model, sent) = open(cx);
        cx.update_window(handle, |_, window, cx| reset_chat(4, model, window, cx)).unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(sent.lock().unwrap().is_empty());
            window.click("confirm-reset", cx);
        })
        .unwrap();
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::NewSession { workspace: 4 }));
    }

    #[test]
    fn opens_in_finder() {
        let args = |c: &Command| c.get_args().map(OsStr::to_os_string).collect::<Vec<_>>();
        assert_eq!(args(&finder_command(Path::new("/w/fix"))), ["/w/fix"]);
    }
}
