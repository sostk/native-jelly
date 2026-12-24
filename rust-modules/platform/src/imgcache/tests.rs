use super::*;

// Holds the global test lock for the whole test (the first dir a test makes takes it, later ones
// ride on it): `storage::diagnostics`'s umask test makes every file created during its window
// unreadable, and this fixture writes (and then reads back) real files.
struct TestDir(PathBuf, #[allow(dead_code)] Option<nj_base::testlock::Serial>);
impl TestDir {
    fn new() -> Self {
        let serial = (!nj_base::testlock::held()).then(nj_base::testlock::serial);
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "plx-imgcache-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path, serial)
    }
    fn cache(&self, entries: usize, bytes: u64) -> Cache {
        Cache::new(vec![self.0.clone()], Limits { entries, bytes })
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn art(server: &str, path: &str, query: &str) -> Option<DiskKey> {
    classify_request(server, path, query, &["api_key"])
}

fn poster(id: usize) -> DiskKey {
    art("https://jf.test/jellyfin", &format!("/Items/{id}/Images/Primary"), "maxWidth=250&maxHeight=375&tag=t").unwrap()
}

#[test]
fn keys_include_namespace_path_and_every_query_field() {
    const PATH: &str = "/Items/1/Images/Primary";
    const QUERY: &str = "maxWidth=250&maxHeight=375&quality=90&tag=t1&api_key=one";
    let name = art("server-a", PATH, QUERY).unwrap().name;
    assert_ne!(name, art("server-b", PATH, QUERY).unwrap().name);
    assert_ne!(name, art("server-a", "/Items/2/Images/Primary", QUERY).unwrap().name);
    for query in [
        QUERY.replace("maxWidth=250", "maxWidth=251"),
        QUERY.replace("maxHeight=375", "maxHeight=376"),
        QUERY.replace("tag=t1", "tag=t2"),
        format!("{QUERY}&format=Png"),
    ] {
        assert_ne!(name, art("server-a", PATH, &query).unwrap().name, "{query}");
    }
    // the ignored credential, the order and the percent spelling do not name a picture
    let same = "api_key=two&tag=%74%31&quality=90&maxHeight=375&maxWidth=250";
    assert_eq!(name, art("server-a", PATH, same).unwrap().name);
    assert!(name.starts_with("image-") && name.ends_with(".img"));
    assert!(cache_name(&name));
    assert!(art("", PATH, QUERY).is_none());
    assert!(art("server-a", "", QUERY).is_none());
    assert_eq!(
        percent_decode("plus+stays%2Bbad%zz%2"),
        "plus+stays+bad%zz%2"
    );
}

/// An older version kept avatars as bare bytes under `avatar-*.img` and images under keys no
/// request builds now. Nothing reads them, and they must not stay outside the cache's limits.
#[test]
fn files_an_older_version_left_are_counted_evicted_and_cleared() {
    let old_name = |prefix: &str, digit: char| format!("{prefix}-{}.img", String::from(digit).repeat(64));
    let dir = TestDir::new();
    let mut image = MAGIC.to_vec();
    image.extend_from_slice(&100u64.to_le_bytes());
    image.extend_from_slice(&3u64.to_le_bytes());
    image.extend_from_slice(b"old");
    let files = [(old_name("avatar", 'a'), b"legacy avatar".to_vec(), 100), (old_name("image", 'b'), image.clone(), 200)];
    for (name, bytes, age) in &files {
        fs::write(dir.0.join(name), bytes).unwrap();
        File::options().write(true).open(dir.0.join(name)).unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(*age)).unwrap();
    }
    let cache = dir.cache(2, MAX_BYTES);
    assert!(cache.read_at(0, &poster(0)).is_none());
    assert_eq!(cache.stats().entries, 2);
    assert_eq!(cache.stats().bytes, (b"legacy avatar".len() + image.len()) as u64);
    // the oldest goes first
    assert!(cache.write_at(0, &poster(1), b"new"));
    assert!(!dir.0.join(&files[0].0).exists());
    assert!(dir.0.join(&files[1].0).exists());
    assert_eq!(cache.stats().eviction, 1);
    fs::write(dir.0.join(old_name("avatar", 'c')), b"another").unwrap();
    cache.clear();
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}

#[test]
fn more_than_a_thousand_images_survive_reopen_without_network() {
    let dir = TestDir::new();
    let cache = dir.cache(MAX_ENTRIES, MAX_BYTES);
    for id in 0..1200 {
        assert!(cache.write_at(0, &poster(id), &id.to_le_bytes()));
    }
    assert_eq!(cache.stats().entries, 1200);
    drop(cache);
    let reopened = dir.cache(MAX_ENTRIES, MAX_BYTES);
    for id in 0..1200 {
        let hit = reopened.read_at(0, &poster(id)).unwrap();
        assert_eq!(hit, id.to_le_bytes());
    }
    let stats = reopened.stats();
    assert_eq!(stats.hit, 1200);
    assert_eq!(stats.miss, 0);
    assert_eq!(stats.write, 0);
    assert_eq!(stats.entries, 1200);
    assert_eq!(
        stats.bytes,
        1200 * (HEADER_LEN + std::mem::size_of::<usize>()) as u64
    );
}

#[test]
fn count_limit_evicts_least_recently_read_and_not_the_recent_hit() {
    let dir = TestDir::new();
    let cache = dir.cache(3, MAX_BYTES);
    for id in 0..3 {
        assert!(cache.write_at(0, &poster(id), b"data"));
    }
    assert!(cache.read_at(0, &poster(0)).is_some());
    assert!(cache.write_at(0, &poster(3), b"next"));
    assert!(cache.read_at(0, &poster(1)).is_none());
    for id in [0, 2, 3] {
        assert!(cache.read_at(0, &poster(id)).is_some());
    }
    assert_eq!(cache.stats().eviction, 1);
    assert_eq!(cache.stats().entries, 3);
}

#[test]
fn byte_limit_and_replacement_account_for_header_and_old_size() {
    let dir = TestDir::new();
    let cache = dir.cache(10, 2 * (HEADER_LEN + 20) as u64);
    assert!(cache.write_at(0, &poster(1), &[1; 20]));
    assert!(cache.write_at(0, &poster(2), &[2; 20]));
    assert!(cache.write_at(0, &poster(2), &[3; 30]));
    assert!(cache.read_at(0, &poster(1)).is_none());
    assert_eq!(cache.stats().bytes, (HEADER_LEN + 30) as u64);
    assert!(cache.write_at(0, &poster(2), &[4; 2]));
    assert_eq!(cache.stats().bytes, (HEADER_LEN + 2) as u64);
    assert!(!cache.write_at(0, &poster(3), &[0; 100]));
    assert_eq!(cache.stats().entries, 1);
    assert_eq!(cache.read_at(0, &poster(2)).unwrap(), [4; 2]);
}

#[test]
fn startup_enforces_new_limits_and_recovers_orphan_temporary_files() {
    let dir = TestDir::new();
    let initial = dir.cache(20, MAX_BYTES);
    for id in 0..10 {
        assert!(initial.write_at(0, &poster(id), b"image"));
        File::options()
            .write(true)
            .open(dir.0.join(&poster(id).name))
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(100 + id as u64))
            .unwrap();
    }
    fs::write(
        dir.0.join(format!("{}.tmp123-4", poster(0).name)),
        b"partial",
    )
    .unwrap();
    drop(initial);
    let cache = dir.cache(4, 3 * (HEADER_LEN + 5) as u64);
    assert!(cache.read_at(0, &poster(9)).is_some());
    assert_eq!(cache.stats().entries, 3);
    assert_eq!(cache.stats().eviction, 7);
    assert!(cache.read_at(0, &poster(6)).is_none());
    assert!(fs::read_dir(&dir.0).unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .contains(".tmp")));
}

#[test]
fn recency_is_written_at_most_hourly_and_survives_reopen() {
    let dir = TestDir::new();
    let cache = dir.cache(2, MAX_BYTES);
    let old = SystemTime::now() - TOUCH_AFTER - Duration::from_secs(10);
    {
        let mut index = cache.index.lock().unwrap();
        cache.initialize(&mut index);
        for id in 0..2 {
            assert!(cache.write_locked(&mut index, &poster(id), b"data"));
            let stamp = old + Duration::from_secs(id as u64);
            File::options()
                .write(true)
                .open(dir.0.join(&poster(id).name))
                .unwrap()
                .set_modified(stamp)
                .unwrap();
            index.entries.get_mut(&poster(id).name).unwrap().touched = stamp;
        }
    }
    let modified = || fs::metadata(dir.0.join(&poster(0).name)).unwrap().modified().unwrap();
    assert!(cache.read_at(0, &poster(0)).is_some());
    let touched = modified();
    assert!(touched > old + Duration::from_secs(1));
    assert!(cache.read_at(0, &poster(0)).is_some());
    assert_eq!(modified(), touched, "do not write metadata on every hit");
    drop(cache);
    let reopened = dir.cache(2, MAX_BYTES);
    assert!(reopened.write_at(0, &poster(2), b"new"));
    assert!(reopened.read_at(0, &poster(1)).is_none());
    assert!(reopened.read_at(0, &poster(0)).is_some());
}

#[test]
fn corrupt_empty_oversized_and_truncated_files_are_misses() {
    let dir = TestDir::new();
    let cache = dir.cache(10, MAX_BYTES);
    assert!(!cache.write_at(0, &poster(0), b""));
    assert!(!cache.write_at(0, &poster(0), &vec![0; MAX_FILE + 1]));
    for id in 0..4 {
        assert!(cache.write_at(0, &poster(id), b"some bytes"));
    }
    fs::write(dir.0.join(&poster(0).name), b"not a valid header").unwrap();
    File::options()
        .write(true)
        .open(dir.0.join(&poster(1).name))
        .unwrap()
        .set_len((MAX_FILE + HEADER_LEN + 1) as u64)
        .unwrap();
    File::options()
        .write(true)
        .open(dir.0.join(&poster(2).name))
        .unwrap()
        .set_len(0)
        .unwrap();
    File::options()
        .write(true)
        .open(dir.0.join(&poster(3).name))
        .unwrap()
        .set_len((HEADER_LEN + 1) as u64)
        .unwrap();
    for id in 0..4 {
        assert!(cache.read_at(0, &poster(id)).is_none());
    }
    assert_eq!(cache.stats().entries, 0);
    assert_eq!(cache.stats().bytes, 0);
    // Oversized residue present before initialization is bounded and removed too.
    File::create(dir.0.join(&poster(5).name))
        .unwrap()
        .set_len((MAX_FILE * 4) as u64)
        .unwrap();
    let reopened = dir.cache(10, MAX_BYTES);
    assert!(reopened.read_at(0, &poster(5)).is_none());
    assert_eq!(reopened.stats().entries, 0);
}

#[test]
fn clear_scrubs_all_candidates_and_rejects_old_reads_writes_and_removes() {
    let primary = TestDir::new();
    let fallback = TestDir::new();
    let cache = Cache::new(
        vec![primary.0.clone(), fallback.0.clone()],
        Limits {
            entries: 10,
            bytes: MAX_BYTES,
        },
    );
    assert!(cache.write_at(0, &poster(0), b"old account"));
    fs::write(fallback.0.join(&poster(1).name), b"other location").unwrap();
    fs::write(fallback.0.join("avatar-old.img.tmp123"), b"partial").unwrap();
    fs::write(fallback.0.join("keep.txt"), b"unrelated").unwrap();
    cache.clear();
    assert_eq!(cache.generation.load(Ordering::Acquire), 1);
    assert!(!fallback.0.join(&poster(1).name).exists());
    assert!(!fallback.0.join("avatar-old.img.tmp123").exists());
    assert!(fallback.0.join("keep.txt").exists());
    assert!(!cache.write_at(0, &poster(0), b"late fetch"));
    assert!(cache.write_at(1, &poster(0), b"new account"));
    assert!(cache.read_at(0, &poster(0)).is_none());
    cache.remove_at(0, &poster(0));
    assert_eq!(cache.read_at(1, &poster(0)).unwrap(), b"new account");
}

#[test]
fn concurrent_clear_waits_for_gate_and_late_write_is_rejected() {
    let dir = TestDir::new();
    let cache = std::sync::Arc::new(dir.cache(10, MAX_BYTES));
    assert!(cache.write_at(0, &poster(0), b"old"));
    let held = cache.index.lock().unwrap();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let worker_cache = cache.clone();
    let clear = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        worker_cache.clear();
    });
    started_rx.recv().unwrap();
    assert_eq!(cache.generation.load(Ordering::Acquire), 0);
    drop(held);
    clear.join().unwrap();
    assert!(!cache.write_at(0, &poster(0), b"late"));
    assert_eq!(cache.stats().entries, 0);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}

#[test]
fn failed_atomic_write_keeps_previous_entry_and_accurate_accounting() {
    let dir = TestDir::new();
    let cache = dir.cache(10, MAX_BYTES);
    assert!(cache.write_at(0, &poster(0), b"original"));
    let before = cache.stats();
    fs::create_dir(dir.0.join(format!("{}.tmp", poster(0).name))).unwrap();
    assert!(!cache.write_at(0, &poster(0), b"replacement"));
    assert_eq!(cache.stats().bytes, before.bytes);
    assert_eq!(cache.stats().entries, before.entries);
    assert_eq!(cache.stats().write, before.write);
    assert_eq!(cache.read_at(0, &poster(0)).unwrap(), b"original");
}

#[test]
fn unavailable_storage_is_harmless_and_stats_do_not_initialize_it() {
    let dir = TestDir::new();
    let file = dir.0.join("regular-file");
    fs::write(&file, b"cannot create directory here").unwrap();
    let cache = Cache::new(
        vec![file],
        Limits {
            entries: 10,
            bytes: MAX_BYTES,
        },
    );
    assert_eq!(cache.stats().entries, 0);
    assert!(!cache.index.lock().unwrap().initialized);
    assert!(cache.read_at(0, &poster(0)).is_none());
    assert!(!cache.write_at(0, &poster(0), b"image"));
    assert_eq!(cache.stats().miss, 1);
}
