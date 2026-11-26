use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use pulpo_server::paths::state_dir;
use pulpo_server::server;
use serde::{Deserialize, Serialize};

use crate::terminals::Node;

#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Panel {
    #[default]
    Shown,
    Hidden,
    Expanded,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub current: Option<u64>,
    pub divider: Vec<f32>,
    pub collapsed: Vec<PathBuf>,
    pub panel: Panel,
    pub terminals: BTreeMap<u64, Node>,
}

/// A development app run from one of our terminals keeps its own, like its server.
fn file() -> PathBuf {
    state_dir().join(if server::nested() { "layout-nested.json" } else { "layout.json" })
}

pub fn load() -> Layout {
    fs::read(file()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

pub fn save(layout: &Layout) {
    let (file, tmp) = (file(), file().with_extension("json.tmp"));
    let _ = fs::create_dir_all(state_dir()).and_then(|()| fs::write(&tmp, serde_json::to_vec(layout).expect("a layout serializes"))).and_then(|()| fs::rename(&tmp, file));
}

#[cfg(test)]
pub(crate) fn scratch(name: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("pulpo-desktop-{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_round_trips() {
        pulpo_server::paths::use_test_root(&scratch("layout"));
        let layout = Layout { current: Some(4), divider: vec![220., 640., 420.], collapsed: vec!["/code/shop".into()], panel: Panel::Expanded, ..Layout::default() };
        save(&layout);
        assert_eq!(load(), layout);
        let nested = std::env::var_os("PULPO_DESKTOP_TAB").is_some();
        assert_eq!((state_dir().join("layout.json").exists(), state_dir().join("layout-nested.json").exists()), (!nested, nested));
    }

    #[test]
    fn layout_keeps_the_splits_per_workspace() {
        pulpo_server::paths::use_test_root(&scratch("layout-splits"));
        let leaf = |tag: &str| Box::new(Node::Leaf(tag.into()));
        let terminals = BTreeMap::from([(3, Node::Split { down: true, a: leaf("a"), b: leaf("b") }), (7, Node::Leaf("c".into()))]);
        let layout = Layout { terminals, ..Layout::default() };
        save(&layout);
        assert_eq!(load(), layout);
    }

    #[test]
    fn a_missing_or_broken_file_gives_the_default() {
        pulpo_server::paths::use_test_root(&scratch("layout-broken"));
        assert_eq!(load(), Layout::default());
        std::fs::create_dir_all(state_dir()).unwrap();
        std::fs::write(state_dir().join("layout.json"), "{nope").unwrap();
        assert_eq!(load(), Layout::default());
    }
}
