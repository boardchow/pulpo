use std::fs;
use std::path::Path;

use pulpo_server::proto::PROTOCOL;

fn same_file(a: &Path, b: &Path) -> bool {
    let resolve = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    resolve(a) == resolve(b)
}

/// `mine_built` is from when the app started: the file may since have been replaced by a newer build.
pub fn should_upgrade(server_exe: &Path, server_built: u64, server_protocol: u32, mine: &Path, mine_built: u64) -> bool {
    same_file(server_exe, mine) && (server_protocol < PROTOCOL || server_protocol == PROTOCOL && mine_built > server_built)
}

pub fn server_is_newer(server_exe: &Path, server_built: u64, server_protocol: u32, mine: &Path, mine_built: u64) -> bool {
    same_file(server_exe, mine) && (server_protocol > PROTOCOL || server_protocol == PROTOCOL && server_built > mine_built)
}

pub fn blocked_by_other_build(server_exe: &Path, server_protocol: u32, mine: &Path) -> bool {
    server_protocol != PROTOCOL && !same_file(server_exe, mine)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_only_its_own_older_server() {
        let me = std::env::current_exe().unwrap();
        let elsewhere = Path::new("/elsewhere/pulpo-desktop");
        for (exe, built, protocol, upgrade, newer) in [
            (me.as_path(), 10, PROTOCOL, true, false),
            (&me, 20, PROTOCOL, false, false),
            (&me, 20, PROTOCOL - 1, true, false),
            (&me, 30, PROTOCOL - 1, true, false),
            (&me, 30, PROTOCOL, false, true),
            (&me, 10, PROTOCOL + 1, false, true),
            (&me, 30, PROTOCOL + 1, false, true),
            (elsewhere, 10, PROTOCOL, false, false),
            (elsewhere, 30, PROTOCOL + 1, false, false),
        ] {
            assert_eq!((should_upgrade(exe, built, protocol, &me, 20), server_is_newer(exe, built, protocol, &me, 20)), (upgrade, newer), "{exe:?} {built} {protocol}");
        }
    }
}
