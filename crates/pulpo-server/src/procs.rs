use std::process::Command;

pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
}

pub fn table() -> Vec<Proc> {
    let out = Command::new("ps").args(["-A", "-o", "pid=,ppid=,pgid="]).output();
    out.map(|o| parse_ps(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

fn parse_ps(text: &str) -> Vec<Proc> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let mut number = || fields.next()?.parse().ok();
            Some(Proc { pid: number()?, ppid: number()?, pgid: number()? })
        })
        .collect()
}

pub fn tree(table: &[Proc], root: i32) -> Vec<&Proc> {
    let mut found: Vec<&Proc> = table.iter().filter(|p| p.pid == root).collect();
    let mut i = 0;
    while i < found.len() {
        let parent = found[i].pid;
        found.extend(table.iter().filter(|p| p.ppid == parent && p.pid != parent));
        i += 1;
    }
    found
}

/// Its `argv[0]` without starting `ps`. Not the executable: Claude's runs from a file named after its version.
pub fn name(pid: i32) -> Option<String> {
    // A program running as root, like sudo, doesn't show its arguments: its executable, then.
    let name = argv0(pid).or_else(|| executable(pid))?;
    let name = name.rsplit('/').next()?.trim_start_matches('-');
    (!name.is_empty()).then(|| name.to_string())
}

fn argv0(pid: i32) -> Option<String> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size = 0;
    let mut sysctl = |buf: *mut libc::c_void, size: &mut usize| unsafe { libc::sysctl(mib.as_mut_ptr(), 3, buf, size, std::ptr::null_mut(), 0) };
    if sysctl(std::ptr::null_mut(), &mut size) != 0 {
        return None;
    }
    let mut buf = vec![0u8; size];
    if sysctl(buf.as_mut_ptr().cast(), &mut size) != 0 {
        return None;
    }
    // argc, the executable's path, padding, then the arguments.
    let rest = buf.get(size_of::<i32>()..size)?;
    let path_end = rest.iter().position(|&b| b == 0)?;
    let argv0 = rest[path_end..].split(|&b| b == 0).find(|arg| !arg.is_empty())?;
    Some(String::from_utf8_lossy(argv0).into_owned())
}

fn executable(pid: i32) -> Option<String> {
    let mut buf = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_a_terminal_process_tree() {
        let table = parse_ps(
            "    1     0     1 /sbin/launchd
  100     1   100 -zsh
  101   100   101 /opt/homebrew/bin/node
  102   101   101 /Applications/Docker.app/Contents/Resources/bin/docker compose
  200     1   200 /bin/zsh
",
        );
        assert_eq!(table.len(), 5);
        let pids: Vec<i32> = tree(&table, 100).iter().map(|p| p.pid).collect();
        assert_eq!(pids, [100, 101, 102]);
        assert!(tree(&table, 999).is_empty());
    }

    #[test]
    fn names_a_process_by_its_argv0() {
        let mut child = std::process::Command::new("sleep").arg("5").spawn().unwrap();
        let name = name(child.id() as i32);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(name.as_deref(), Some("sleep"));
    }
}
