use std::path::{Path, PathBuf};
use std::process::Command;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, v_flex};
use gpui_kit::{App, AppContext as _, Entity, Focusable as _, InteractiveElement as _, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div, px};
use pulpo_server::proto::ToServer;
use pulpo_server::workspaces::{Kind, Workspace};
use pulpo_server::worktree::{self, Worktree};

use crate::model::Model;

const LOG_LINES: usize = 400;

fn send(model: &Entity<Model>, message: ToServer, cx: &App) {
    if let Some(link) = &model.read(cx).link {
        link.send(&message);
    }
}

fn run(mut command: Command) {
    let _ = command.spawn();
}

fn finder_command(root: &Path) -> Command {
    let mut command = Command::new("open");
    command.arg(root);
    command
}

fn console_command(log: &Path) -> Command {
    let mut command = Command::new("open");
    command.args(["-a", "Console"]).arg(log);
    command
}

fn last_lines(log: &Path) -> String {
    match std::fs::read(log) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let lines: Vec<&str> = text.lines().collect();
            lines[lines.len().saturating_sub(LOG_LINES)..].join("\n")
        }
        Err(_) => "The log isn't there anymore.".into(),
    }
}

pub fn rename(ws: &Workspace, model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let id = ws.id;
    let input = cx.new(|cx| InputState::new(window, cx).default_value(ws.label.clone()));
    let focus = input.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let (ok, model, field) = (input.clone(), model.clone(), input.clone());
        dialog
            .title("Rename workspace")
            .w(px(420.))
            .child(Input::new(&field).id("rename-input"))
            .on_ok(move |_, _, cx| {
                let label = ok.read(cx).value().trim().to_string();
                if !label.is_empty() {
                    send(&model, ToServer::Rename { id, label }, cx);
                }
                true
            })
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("rename-cancel").label("Cancel")))
                    .child(DialogAction::new().child(Button::new("rename-ok").primary().label("Rename"))),
            )
    });
    window.defer(cx, move |window, cx| window.focus(&focus.focus_handle(cx), cx));
}

pub fn reset_database(ws: &Workspace, model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let (id, label) = (ws.id, ws.label.clone());
    window.open_alert_dialog(cx, move |alert, _, _| {
        let model = model.clone();
        alert
            .title(format!("Reset the database of {label}?"))
            .description("Its data is replaced by a fresh copy of main's.")
            .confirm()
            .ok_text("Reset")
            .on_ok(move |_, _, cx| {
                send(&model, ToServer::ResetDatabase { id }, cx);
                true
            })
    });
}

pub fn open_in_finder(ws: &Workspace) {
    run(finder_command(&ws.root));
}

pub fn delete(ws: &Workspace, model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let (id, label, folder) = (ws.id, ws.label.clone(), ws.kind == Kind::Folder);
    let worktree: Option<Worktree> = ws.worktree.clone().filter(|_| !folder);
    window.spawn(cx, async move |cx| {
        let (lost, kept) = match worktree {
            Some(wt) => cx.background_spawn(async move { (worktree::unsaved(&wt), worktree::kept_branch(&wt)) }).await,
            None => (Vec::new(), None),
        };
        let mut lines = lost;
        lines.extend(kept.map(|branch| format!("The branch {branch} is kept.")));
        if folder {
            lines.push("Its folder stays.".into());
        }
        cx.update(|window, cx| open_delete_dialog(id, label, lines, model, window, cx)).ok();
    })
    .detach();
}

fn open_delete_dialog(id: u64, label: String, lines: Vec<String>, model: Entity<Model>, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let model = model.clone();
        let text: SharedString = lines.join("\n").into();
        alert
            .title(format!("Delete {label}?"))
            .child(v_flex().id("delete-body").test_support().aria_label(text.clone()).gap_1().text_sm().text_color(cx.theme().muted_foreground).children(lines.iter().map(|line| div().child(line.clone()))))
            .on_ok(move |_, _, cx| {
                send(&model, ToServer::Delete { id }, cx);
                true
            })
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("cancel-delete").label("Cancel")))
                    .child(DialogAction::new().child(Button::new("confirm-delete").danger().label("Delete"))),
            )
    });
}

fn log_title(log: &Path) -> &'static str {
    let name = log.file_name().unwrap_or_default().to_string_lossy();
    if name.starts_with("remove-") {
        "Removal log"
    } else if name.starts_with("reset-") {
        "Reset log"
    } else {
        "Setup log"
    }
}

pub fn show_log(path: &Path, window: &mut Window, cx: &mut App) {
    let path: PathBuf = path.to_path_buf();
    window
        .spawn(cx, async move |cx| {
            let read = path.clone();
            let text = cx.background_spawn(async move { last_lines(&read) }).await;
            cx.update(|window, cx| open_log(path, text.into(), window, cx)).ok();
        })
        .detach();
}

fn open_log(path: PathBuf, text: SharedString, window: &mut Window, cx: &mut App) {
    let title = log_title(&path);
    window.open_dialog(cx, move |dialog, _, cx| {
        let console = path.clone();
        dialog
            .title(div().id("log-title").test_support().aria_label(title).child(title))
            .w(px(760.))
            .child(
                div()
                    .id("log")
                    .test_support()
                    .aria_label(text.clone())
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .whitespace_nowrap()
                    .child(text.clone()),
            )
            .footer(
                DialogFooter::new()
                    .child(Button::new("open-console").label("Open in Console").on_click(move |_, _, _| run(console_command(&console))))
                    .child(DialogClose::new().child(Button::new("close-log").primary().label("Close"))),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, Point, TestAppContext, WindowBounds, WindowOptions, size};
    use pulpo_server::client;
    use pulpo_server::workspaces::Phase;
    use std::ffi::OsStr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    fn temp_dir(name: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("pulpo-app-{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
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
            cx.set_reduce_motion(true);
        });
        let (link, sent) = client::recorder();
        let model = cx.update(|cx| cx.new(|_| Model { workspaces: vec![], current: None, link: Some(link), connected: true, upgraded: false }));
        let bounds = Bounds { origin: Point::default(), size: size(px(1280.), px(800.)) };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let (handle, _) = cx.update(|cx| gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| crate::shell::Shell::new(model.clone(), cx))).unwrap());
        (handle, model, sent)
    }

    #[gpui_kit::test]
    fn deleting_warns_about_what_would_be_lost(cx: &mut TestAppContext) {
        let (handle, model, sent) = open(cx);
        let ws = isolated(7, &dirty_repo());
        cx.update_window(handle, |_, window, cx| delete(&ws, model, window, cx)).unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("delete-body").label().unwrap().contains("1 uncommitted change"));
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
        cx.update_window(handle, |_, window, cx| delete(&ws, model, window, cx)).unwrap();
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

    #[gpui_kit::test]
    fn resetting_the_database_asks_first(cx: &mut TestAppContext) {
        let (handle, model, sent) = open(cx);
        let ws = isolated(4, Path::new("/code/shop"));
        cx.update_window(handle, |_, window, cx| {
            reset_database(&ws, model, window, cx);
            window.render_frame(cx);
            assert!(sent.lock().unwrap().is_empty());
            window.click("ok", cx);
        })
        .unwrap();
        assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::ResetDatabase { id: 4 }));
    }

    #[gpui_kit::test]
    fn the_log_dialog_says_when_the_file_is_gone(cx: &mut TestAppContext) {
        let (handle, _, _) = open(cx);
        cx.update_window(handle, |_, window, cx| show_log(Path::new("/nowhere/setup-shop-a.log"), window, cx)).unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("open-console").is_some());
            assert_eq!(window.find("log-title").label(), Some("Setup log"));
            assert_eq!(window.find("log").label(), Some("The log isn't there anymore."));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn the_log_dialog_is_titled_by_its_kind(cx: &mut TestAppContext) {
        let (handle, _, _) = open(cx);
        let log = temp_dir("removal").join("remove-shop-a.log");
        std::fs::write(&log, b"Removing\n\xff\xfe\n").unwrap();
        cx.update_window(handle, |_, window, cx| show_log(&log, window, cx)).unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("log-title").label(), Some("Removal log"));
            assert_eq!(window.find("log").label(), Some("Removing\n\u{fffd}\u{fffd}"));
        })
        .unwrap();
        assert_eq!(log_title(Path::new("/l/reset-shop-a.log")), "Reset log");
    }

    #[test]
    fn the_log_keeps_its_last_400_lines() {
        let log = temp_dir("log").join("setup.log");
        std::fs::write(&log, (1..=500).map(|n| format!("line {n}\n")).collect::<String>()).unwrap();
        let text = last_lines(&log);
        assert_eq!(text.lines().count(), 400);
        assert!(text.starts_with("line 101\n") && text.ends_with("line 500"));
    }

    #[test]
    fn opens_with_the_right_commands() {
        let args = |c: &Command| c.get_args().map(OsStr::to_os_string).collect::<Vec<_>>();
        assert_eq!(args(&finder_command(Path::new("/w/fix"))), ["/w/fix"]);
        assert_eq!(args(&console_command(Path::new("/w/setup.log"))), ["-a", "Console", "/w/setup.log"]);
    }
}
