use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{AppContext as _, Context, Window};
use pulpo_server::client::{self, Event, Link};
use pulpo_server::proto::{ToClient, ToServer};
use pulpo_server::server;
use pulpo_server::workspaces::Workspace;

use crate::upgrade;

pub const NOT_CONNECTED: &str = "Not connected to the server yet.";

pub struct Model {
    pub workspaces: Vec<Workspace>,
    pub current: Option<u64>,
    pub link: Option<Link>,
    pub connected: bool,
    pub upgraded: bool,
    /// The repository and label of the workspace this app asked for: selected once it shows.
    pub pending: Option<(PathBuf, String)>,
}

impl Model {
    pub fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.upgraded = false;
        cx.spawn_in(window, async move |this, cx| {
            let (tx, rx) = smol::channel::unbounded();
            let link = cx
                .background_spawn(async move {
                    client::connect(move |event| {
                        let _ = tx.send_blocking(event);
                    })
                })
                .await;
            match link {
                Ok(link) => this.update(cx, |m, _| m.link = Some(link)).ok()?,
                Err(e) => {
                    eprintln!("{e:#}");
                    cx.update(|window, cx| this.update(cx, |m, cx| m.apply(Event::Gone, window, cx))).ok()?.ok()?;
                }
            }
            while let Ok(event) = rx.recv().await {
                cx.update(|window, cx| this.update(cx, |m, cx| m.apply(event, window, cx))).ok()?.ok()?;
            }
            Some(())
        })
        .detach();
    }

    pub fn apply(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Message(ToClient::Hello { protocol, exe, built, .. }) => {
                self.connected = true;
                if let Ok(mine) = std::env::current_exe() {
                    if !self.upgraded && upgrade::should_upgrade(&exe, built, protocol, &mine, server::built(&mine)) {
                        self.upgraded = true;
                        if let Some(link) = &self.link {
                            link.send(&ToServer::Upgrade { exe: mine });
                        }
                    } else if upgrade::blocked_by_other_build(&exe, protocol, &mine) {
                        let message = "Another Pulpo build is running the server. Quit it to use this one.";
                        window.push_notification(Notification::warning(message), cx);
                    }
                }
            }
            Event::Message(ToClient::Workspaces { list }) => {
                let new = self.pending.as_ref().and_then(|(repo, label)| {
                    list.iter().filter(|w| &w.repo == repo && &w.label == label && !self.workspaces.iter().any(|o| o.id == w.id)).map(|w| w.id).max()
                });
                if new.is_some() {
                    (self.current, self.pending) = (new, None);
                }
                self.workspaces = list;
                if self.current().is_none() {
                    self.current = self.workspaces.first().map(|w| w.id);
                }
            }
            Event::Message(ToClient::Error { message }) => window.push_notification(Notification::error(message), cx),
            Event::Message(ToClient::Terminals { .. } | ToClient::Spawned { .. } | ToClient::Copied { .. }) | Event::Screen(..) => {}
            Event::Gone => {
                self.connected = false;
                self.link = None;
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    cx.update(|window, cx| this.update(cx, |m, cx| m.connect(window, cx)))
                })
                .detach();
            }
        }
        cx.notify();
    }

    pub fn groups(&self) -> Vec<(PathBuf, Vec<&Workspace>)> {
        let mut groups: Vec<(PathBuf, Vec<&Workspace>)> = Vec::new();
        for ws in &self.workspaces {
            match groups.iter_mut().find(|(repo, _)| *repo == ws.repo) {
                Some((_, list)) => list.push(ws),
                None => groups.push((ws.repo.clone(), vec![ws])),
            }
        }
        for (_, list) in &mut groups {
            list.sort_by_key(|w| std::cmp::Reverse(w.id));
        }
        groups
    }

    pub fn current(&self) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| Some(w.id) == self.current)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, VisualTestContext};
    use pulpo_server::workspaces::{Kind, Phase};

    pub(crate) fn ws(id: u64, repo: &str) -> Workspace {
        Workspace { id, label: format!("ws-{id}"), repo: repo.into(), root: repo.into(), kind: Kind::Isolated, phase: Phase::Ready, worktree: None }
    }

    #[test]
    fn groups_by_repo_newest_first() {
        let m = Model { workspaces: vec![ws(1, "/a"), ws(2, "/b"), ws(3, "/a")], current: None, link: None, connected: true, upgraded: false, pending: None };
        let g: Vec<(PathBuf, Vec<u64>)> = m.groups().into_iter().map(|(r, l)| (r, l.iter().map(|w| w.id).collect())).collect();
        assert_eq!(g, vec![("/a".into(), vec![3, 1]), ("/b".into(), vec![2])]);
    }

    #[gpui_kit::test]
    fn keeps_the_current_workspace_across_updates_and_falls_back(cx: &mut TestAppContext) {
        let model = cx.new(|_| Model { workspaces: vec![ws(1, "/a"), ws(2, "/a")], current: Some(2), link: None, connected: true, upgraded: false, pending: None });
        let cx = cx.add_empty_window();
        let apply = |cx: &mut VisualTestContext, list| cx.update(|window, cx| model.update(cx, |m, cx| m.apply(Event::Message(ToClient::Workspaces { list }), window, cx)));
        apply(cx, vec![ws(1, "/a"), ws(2, "/a"), ws(3, "/a")]);
        assert_eq!(model.read_with(cx, |m, _| m.current), Some(2));
        apply(cx, vec![ws(1, "/a")]);
        assert_eq!(model.read_with(cx, |m, _| m.current), Some(1));
    }

    #[gpui_kit::test]
    fn selects_the_workspace_it_asked_for_once_it_shows(cx: &mut TestAppContext) {
        let old = Workspace { label: "fix".into(), ..ws(1, "/a") };
        let model = cx.new(|_| Model { workspaces: vec![old.clone()], current: Some(1), link: None, connected: true, upgraded: false, pending: Some(("/a".into(), "fix".into())) });
        let cx = cx.add_empty_window();
        let apply = |cx: &mut VisualTestContext, list| cx.update(|window, cx| model.update(cx, |m, cx| m.apply(Event::Message(ToClient::Workspaces { list }), window, cx)));
        apply(cx, vec![old.clone(), ws(2, "/a")]);
        assert_eq!(model.read_with(cx, |m, _| m.current), Some(1));
        apply(cx, vec![old.clone(), ws(2, "/a"), Workspace { label: "fix".into(), ..ws(3, "/b") }, Workspace { label: "fix".into(), ..ws(4, "/a") }]);
        assert_eq!(model.read_with(cx, |m, _| (m.current, m.pending.clone())), (Some(4), None));
    }

    #[gpui_kit::test]
    fn sends_upgrade_once_per_connection(cx: &mut TestAppContext) {
        let (link, sent) = pulpo_server::client::recorder();
        let model = cx.new(|_| Model { workspaces: vec![], current: None, link: Some(link), connected: false, upgraded: false, pending: None });
        let cx = cx.add_empty_window();
        let me = std::env::current_exe().unwrap();
        let hello = || Event::Message(ToClient::Hello { protocol: 1, pid: 1, exe: me.clone(), built: 0 });
        cx.update(|window, cx| model.update(cx, |m, cx| m.apply(hello(), window, cx)));
        cx.update(|window, cx| model.update(cx, |m, cx| m.apply(hello(), window, cx)));
        assert_eq!(*sent.lock().unwrap(), vec![ToServer::Upgrade { exe: me.clone() }]);
        cx.update(|_, cx| model.update(cx, |m, _| m.upgraded = false));
        cx.update(|window, cx| model.update(cx, |m, cx| m.apply(hello(), window, cx)));
        assert_eq!(sent.lock().unwrap().len(), 2);
    }
}
