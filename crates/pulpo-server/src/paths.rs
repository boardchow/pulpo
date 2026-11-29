use std::path::PathBuf;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static TEST_ROOT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(any(test, feature = "test-support"))]
pub fn use_test_root(root: &std::path::Path) {
    TEST_ROOT.with_borrow_mut(|r| *r = Some(root.to_path_buf()));
}

#[cfg(any(test, feature = "test-support"))]
fn test_dir(name: &str) -> Option<PathBuf> {
    TEST_ROOT.with_borrow(|r| r.as_ref().map(|root| root.join(name)))
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| home().join(fallback))
}

pub fn state_dir() -> PathBuf {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(dir) = test_dir("state") {
        return dir;
    }
    xdg("XDG_STATE_HOME", ".local/state").join("pulpo")
}

pub fn config_dir() -> PathBuf {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(dir) = test_dir("config") {
        return dir;
    }
    xdg("XDG_CONFIG_HOME", ".config").join("pulpo")
}

pub fn workspaces_dir() -> PathBuf {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(dir) = test_dir("workspaces") {
        return dir;
    }
    home().join(".pulpo/workspaces")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_live_under_the_test_root() {
        let root = std::env::temp_dir().join(format!("pa-paths-{}", std::process::id()));
        use_test_root(&root);
        assert_eq!(state_dir(), root.join("state"));
        assert_eq!(config_dir(), root.join("config"));
        assert_eq!(workspaces_dir(), root.join("workspaces"));
    }

    #[test]
    fn folders_default_to_pulpos_own() {
        assert!(workspaces_dir().ends_with(".pulpo/workspaces"));
        assert!(state_dir().ends_with("pulpo"));
        assert!(config_dir().ends_with("pulpo"));
    }
}
