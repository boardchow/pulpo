use std::fs;
use std::path::Path;

use pulpo_server::proto::PROTOCOL;

fn same_file(a: &Path, b: &Path) -> bool {
    let resolve = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    resolve(a) == resolve(b)
}

pub fn should_upgrade(server_exe: &Path, server_built: u64, server_protocol: u32, mine: &Path, mine_built: u64) -> bool {
    same_file(server_exe, mine) && (mine_built > server_built || server_protocol != PROTOCOL)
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
        assert!(should_upgrade(&me, 10, PROTOCOL, &me, 20));
        assert!(!should_upgrade(&me, 20, PROTOCOL, &me, 20));
        assert!(should_upgrade(&me, 20, 0, &me, 20));
        assert!(!should_upgrade(Path::new("/elsewhere/pulpo-desktop"), 10, PROTOCOL, &me, 20));
    }
}
