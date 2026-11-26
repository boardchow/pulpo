use std::time::{Duration, Instant};

use crate::procs;
use crate::pty::Pty;

const AGENTS: [&str; 2] = ["claude", "codex"];

/// Ctrl-C to the front program first (what `docker compose up` stops cleanly on), then hang-up, terminate, kill.
pub struct Stopping {
    /// Taken at once: the processes move to launchd when the shell exits.
    front: Option<i32>,
    groups: Vec<i32>,
    stage: Stage,
    since: Instant,
    /// Claude and Codex quit on a second ctrl-c instead of waiting out the grace.
    agent: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Interrupt,
    HangUp,
    Terminate,
    Kill,
}

impl Stopping {
    pub fn new(pty: &Pty) -> Stopping {
        let (shell, front) = (pty.pid, pty.foreground());
        let table = procs::table();
        let mut groups: Vec<i32> = procs::tree(&table, shell).iter().map(|p| p.pgid).filter(|&g| g > 1).collect();
        groups.sort_unstable();
        groups.dedup();
        // A shell at its prompt has nothing to interrupt.
        let front = front.filter(|&g| g != shell && groups.contains(&g));
        let agent = front.and_then(procs::name).filter(|name| AGENTS.contains(&name.as_str())).map(|_| Instant::now());
        let mut stopping = Stopping { front, groups, stage: Stage::Interrupt, since: Instant::now(), agent };
        stopping.signal(if front.is_some() { Stage::Interrupt } else { Stage::HangUp });
        // With a program to interrupt, the shell is hung up after the grace, with the rest: now, it would pass the hang-up on.
        if front.is_none() {
            pty.hang_up();
        }
        stopping
    }

    /// Whether it still has processes to wait for; reaps the shell so its group can go.
    pub fn advance(&mut self, pty: &mut Pty) -> bool {
        pty.exited();
        self.groups.retain(|&g| unsafe { libc::kill(-g, 0) } == 0);
        if self.groups.is_empty() {
            return false;
        }
        let front_alive = self.front.is_some_and(|g| self.groups.contains(&g));
        if let (Some(group), Some(sent)) = (self.front, self.agent)
            && front_alive
            && self.stage == Stage::Interrupt
            && sent.elapsed() >= Duration::from_millis(500)
        {
            unsafe { libc::kill(-group, libc::SIGINT) };
            self.agent = Some(Instant::now());
        }
        let next = match self.stage {
            Stage::Interrupt if front_alive && self.since.elapsed() < Duration::from_secs(10) => return true,
            Stage::Interrupt => Stage::HangUp,
            Stage::HangUp if self.since.elapsed() < Duration::from_secs(3) => return true,
            Stage::HangUp => Stage::Terminate,
            Stage::Terminate if self.since.elapsed() < Duration::from_secs(3) => return true,
            Stage::Terminate => Stage::Kill,
            // Unkillable (stuck in the kernel): nothing more to do.
            Stage::Kill if self.since.elapsed() >= Duration::from_secs(5) => return false,
            Stage::Kill => Stage::Kill,
        };
        self.signal(next);
        true
    }

    fn signal(&mut self, stage: Stage) {
        let (signal, groups) = match stage {
            Stage::Interrupt => (libc::SIGINT, self.front.into_iter().collect()),
            Stage::HangUp => (libc::SIGHUP, self.groups.clone()),
            Stage::Terminate => (libc::SIGTERM, self.groups.clone()),
            Stage::Kill => (libc::SIGKILL, self.groups.clone()),
        };
        for group in groups {
            unsafe { libc::kill(-group, signal) };
        }
        if stage != self.stage {
            self.stage = stage;
            self.since = Instant::now();
        }
    }
}
