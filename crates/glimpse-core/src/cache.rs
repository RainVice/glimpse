use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::SystemTime,
};

use crate::{FileProbe, PluginView};

/// Cache key automatically invalidated whenever file size or modification time changes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub path: PathBuf,
    pub file_size: u64,
    pub modified: Option<SystemTime>,
}

impl CacheKey {
    pub fn from_probe(probe: &FileProbe) -> Self {
        Self {
            path: probe.path.clone(),
            file_size: probe.file_size,
            modified: probe.modified,
        }
    }

    /// Lightweight metadata-only cache key lookup (no file open / 8KB header read), safe on the UI thread.
    pub fn from_path_metadata(path: &std::path::Path) -> Option<(Self, u64, bool)> {
        let meta = std::fs::metadata(path).ok()?;
        let is_dir = meta.is_dir();
        let file_size = if is_dir { 0 } else { meta.len() };
        let modified = meta.modified().ok();
        Some((
            Self {
                path: path.to_path_buf(),
                file_size,
                modified,
            },
            file_size,
            is_dir,
        ))
    }
}

/// Small bounded thread-safe LRU cache used by the background Preloader so
/// navigating to adjacent sibling files hits decoded views in ~0 ms.
#[derive(Debug)]
pub struct PreviewCache {
    capacity: usize,
    entries: Mutex<VecDeque<(CacheKey, Arc<PluginView>)>>,
}

impl PreviewCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: Mutex::new(VecDeque::with_capacity(capacity.max(1))),
        }
    }

    pub fn get(&self, key: &CacheKey) -> Option<Arc<PluginView>> {
        let mut guard = self.entries.lock().ok()?;
        let pos = guard.iter().position(|(k, _)| k == key)?;
        let entry = guard.remove(pos)?;
        let view = entry.1.clone();
        guard.push_back(entry);
        Some(view)
    }

    pub fn insert(&self, key: CacheKey, view: Arc<PluginView>) {
        let Ok(mut guard) = self.entries.lock() else {
            return;
        };
        if let Some(pos) = guard.iter().position(|(k, _)| k == &key) {
            guard.remove(pos);
        }
        while guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back((key, view));
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.clear();
        }
    }

    pub fn len(&self) -> usize {
        self.entries.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UiNode;

    fn dummy_view(title: &str) -> Arc<PluginView> {
        Arc::new(PluginView::new("test", title, UiNode::text("ok")))
    }

    #[test]
    fn evicts_least_recently_used_entry() {
        let cache = PreviewCache::new(2);
        let k1 = CacheKey {
            path: PathBuf::from("a.txt"),
            file_size: 10,
            modified: None,
        };
        let k2 = CacheKey {
            path: PathBuf::from("b.txt"),
            file_size: 20,
            modified: None,
        };
        let k3 = CacheKey {
            path: PathBuf::from("c.txt"),
            file_size: 30,
            modified: None,
        };

        cache.insert(k1.clone(), dummy_view("a"));
        cache.insert(k2.clone(), dummy_view("b"));
        assert_eq!(cache.get(&k1).unwrap().title, "a");

        cache.insert(k3.clone(), dummy_view("c"));
        assert!(cache.get(&k2).is_none());
        assert_eq!(cache.get(&k1).unwrap().title, "a");
        assert_eq!(cache.get(&k3).unwrap().title, "c");
        assert_eq!(cache.len(), 2);
    }
}
