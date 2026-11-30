mod actions;
mod changes_view;
mod chat_view;
mod composer;
mod files;
mod files_view;
mod keys;
mod layout;
mod model;
mod new_workspace;
mod notes_view;
mod setup_log;
mod shell;
mod sidebar;
mod spin;
mod term_input;
mod term_view;
mod terminals;
mod theme;
mod upgrade;

use std::borrow::Cow;
use std::path::Path;
use std::process::ExitCode;

use gpui_kit::assets::icon_assets;
use gpui_kit::component::TitleBar;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, AssetSource, Entity, Focusable as _, Bounds, QuitMode, SharedString, Size, TitlebarOptions, WindowBounds, WindowOptions, point, px, size};
use pulpo_server::{server, workspaces};

use crate::model::Model;
use crate::shell::Shell;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [command, rest @ ..] if command == "serve" => server::serve(rest),
        [command, root] if command == "forget-workspace" => workspaces::forget_root(Path::new(root)),
        _ => {
            gui();
            Ok(())
        }
    };
    if let Err(e) = result {
        eprintln!("{e:#}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

struct Assets;

icon_assets!(Icons, [Brain, Circle, CircleDot, CornerDownLeft, FileDiff, GitBranch, GitBranchPlus, GitMerge, GitPullRequest, GitPullRequestClosed, GitPullRequestDraft, Github, ListTree, Maximize, MessageSquare, Minimize, NotebookPen, PanelLeftClose, PanelLeftOpen, Pencil, RotateCcw, Wrench]);

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        match path {
            "pulpo.svg" => Ok(Some(Cow::Borrowed(include_bytes!("../assets/pulpo.svg")))),
            "worktree.svg" => Ok(Some(Cow::Borrowed(include_bytes!("../assets/worktree.svg")))),
            "folder.svg" => Ok(Some(Cow::Borrowed(include_bytes!("../assets/folder.svg")))),
            _ => match Icons.load(path)? {
                Some(icon) => Ok(Some(icon)),
                None => gpui_kit::assets::Assets.load(path),
            },
        }
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}

fn gui() {
    let app = gpui_kit::application().with_assets(Assets);
    app.on_reopen(|cx| {
        cx.activate(true);
        if let Some(window) = cx.windows().first() {
            window.update(cx, |_, window, _| window.activate_window()).ok();
        }
    });
    app.run(|cx| {
        gpui_kit::init(cx);
        cx.set_app_identity("sh.pulpo.app", "Pulpo");
        // One window, no way to reopen it: closing it quits (the server keeps running).
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        theme::apply(cx);
        keys::bind(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1280.), px(800.)), cx))),
            window_min_size: Some(Size { width: px(900.), height: px(560.) }),
            // The traffic lights are 16px tall.
            titlebar: Some(TitlebarOptions { traffic_light_position: Some(point(px(14.), (theme::pane_header() - px(16.)) / 2.)), ..TitleBar::title_bar_options() }),
            ..TitleBar::window_options()
        };
        let (handle, shell) = gpui_kit::open_window(options, cx, |window, cx| {
            let model = cx.new(|cx| {
                let built = std::env::current_exe().map_or(0, |exe| server::built(&exe));
                let mut model = Model { workspaces: vec![], current: layout::load().current, link: None, connected: false, upgraded: false, built, pending: None, ..Default::default() };
                model.connect(window, cx);
                model
            });
            on_notification_click(model.clone(), window.window_handle(), cx);
            let shell = cx.new(|cx| Shell::new(model, cx));
            window.focus(&shell.focus_handle(cx), cx);
            shell
        })
        .expect("the window opens");
        shell::ask_before_quitting(handle, shell, cx);
        cx.activate(true);
    });
}

fn on_notification_click(model: Entity<Model>, handle: AnyWindowHandle, cx: &mut App) {
    cx.on_system_notification_response(move |response, cx| {
        let id = response.tag.strip_prefix("workspace-").and_then(|id| id.parse().ok());
        let Some(id) = id.filter(|id| model.read(cx).workspaces.iter().any(|w| w.id == *id)) else { return };
        sidebar::select(&model, id, cx);
        cx.activate(true);
        handle.update(cx, |_, window, _| window.activate_window()).ok();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_the_app_names_is_bundled() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let code: String = std::fs::read_dir(src).unwrap().map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap_or_default()).collect();
        let used: Vec<&str> = code.split("LucideIcon::").skip(1).filter_map(|rest| rest.split(|c: char| !c.is_alphanumeric()).next()).collect();
        for icon in gpui_kit::assets::IconName::ALL.iter().filter(|icon| used.contains(&format!("{icon:?}").as_str())) {
            assert!(matches!(Assets.load(&icon.path()), Ok(Some(_))), "{icon:?} isn't bundled: add it to icon_assets!");
        }
    }
}
