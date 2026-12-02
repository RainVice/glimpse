use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::SystemTime,
};

use crate::{FileProbe, PreviewDocument};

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
}

/// Small bounded thread-safe LRU cache used by the background Preloader so
/// navigating to adjacent sibling files hits decoded documents in ~0 ms.
#[derive(Debug)]
pub struct PreviewCache {
    capacity: usize,
    entries: Mutex<VecDeque<(CacheKey, Arc<PreviewDocument>)>>,
}

impl PreviewCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: Mutex::new(VecDeque::with_capacity(capacity.max(1))),
        }
    }

    pub fn get(&self, key: &CacheKey) -> Option<Arc<PreviewDocument>> {
        let mut guard = self.entries.lock().ok()?;
        let pos = guard.iter().position(|(k, _)| k == key)?;
        let entry = guard.remove(pos)?;
        let doc = entry.1.clone();
        guard.push_back(entry);
        Some(doc)
    }

    pub fn insert(&self, key: CacheKey, doc: Arc<PreviewDocument>) {
        let Ok(mut guard) = self.entries.lock() else {
            return;
        };
        if let Some(pos) = guard.iter().position(|(k, _)| k == &key) {
            guard.remove(pos);
        }
        while guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back((key, doc));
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
    use crate::PreviewBody;

    fn dummy_doc(title: &str) -> Arc<PreviewDocument> {
        Arc::new(PreviewDocument {
            title: title.to_string(),
            subtitle: None,
            decoder_id: "test".to_string(),
            body: PreviewBody::Unsupported {
                reason: "test".to_string(),
            },
            properties: Vec::new(),
            actions: Vec::new(),
        })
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

        cache.insert(k1.clone(), dummy_doc("a"));
        cache.insert(k2.clone(), dummy_doc("b"));
        // Touch k1 so k2 becomes least recently used
        assert_eq!(cache.get(&k1).unwrap().title, "a");

        cache.insert(k3.clone(), dummy_doc("c"));
        assert!(cache.get(&k2).is_none());
        assert_eq!(cache.get(&k1).unwrap().title, "a");
        assert_eq!(cache.get(&k3).unwrap().title, "c");
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn clear_releases_all_entries() {
        let cache = PreviewCache::new(4);
        let k = CacheKey {
            path: PathBuf::from("a.txt"),
            file_size: 1,
            modified: None,
        };
        cache.insert(k.clone(), dummy_doc("a"));
        assert_eq!(cache.len(), 1);
        cache.clear();
        assert!(cache.is_empty());
        assert!(cache.get(&k).is_none());
    }
}
