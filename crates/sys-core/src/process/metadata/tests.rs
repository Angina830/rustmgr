use super::*;
use std::time::{Duration, Instant};

#[test]
fn resolves_current_process_exe_path_and_system_exe_metadata() {
    let own_pid = std::process::id();
    let path = query_process_exe_path(own_pid).expect("own exe path must be queryable");
    assert!(path.exists());

    let cmd = PathBuf::from(r"C:\Windows\System32\cmd.exe");
    if cmd.exists() {
        let meta = query_version_info(&cmd);
        assert!(
            meta.company_name
                .as_deref()
                .unwrap_or_default()
                .contains("Microsoft"),
            "expected Microsoft company name on cmd.exe, got {:?}",
            meta.company_name
        );
        let icon = extract_small_icon_rgba(&cmd);
        assert!(
            icon.is_some(),
            "cmd.exe should yield a valid RGBA shell icon"
        );
        let img = icon.unwrap();
        assert!(img.width > 0 && img.height > 0);
        assert_eq!(img.rgba.len(), (img.width * img.height * 4) as usize);
    }
}

#[test]
fn cache_resolve_now_and_deduplicate() {
    let cache = ProcessMetadataCache::new();
    assert!(cache.is_lazy_icons());
    let key = ProcessKey {
        pid: std::process::id(),
        create_time_100ns: 1,
    };
    let m1 = cache.resolve_now(key);
    assert!(m1.exe_path.is_some());
    assert!(
        m1.icon.is_none(),
        "lazy mode must not eagerly extract shell icons during metadata resolution"
    );
    assert_eq!(cache.cached_icon_count(), 0);
    let m2 = cache
        .get_or_enqueue(key)
        .expect("second lookup must hit cache");
    assert!(Arc::ptr_eq(&m1, &m2));
}

#[test]
fn lazy_icon_request_extracts_on_demand_and_updates_metadata() {
    let cache = ProcessMetadataCache::new_lazy();
    let key = ProcessKey {
        pid: std::process::id(),
        create_time_100ns: 42,
    };
    let initial = cache.resolve_now(key);
    let exe_path = initial.exe_path.clone().expect("own exe path");
    assert!(initial.icon.is_none());
    assert!(cache.get_cached_icon(&exe_path).is_none());

    cache.request_icon(&exe_path);
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut extracted = None;
    while Instant::now() < deadline {
        if let Some(icon) = cache.get_cached_icon(&exe_path) {
            extracted = Some(icon);
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    let icon = extracted.expect("on-demand lazy icon request must resolve");
    assert!(icon.width > 0 && icon.height > 0);
    assert_eq!(cache.cached_icon_count(), 1);

    let refreshed = cache
        .get_or_enqueue(key)
        .expect("cached process metadata must reflect newly loaded icon");
    assert!(
        refreshed
            .icon
            .as_ref()
            .is_some_and(|ic| Arc::ptr_eq(ic, &icon))
    );
}

#[test]
fn bounded_icon_store_evicts_least_recently_used_and_deduplicates() {
    let make_icon = |seed: u8| IconImage {
        width: 2,
        height: 2,
        rgba: vec![seed; 16],
    };

    let mut store = BoundedIconStore::new(2);
    let (a1, ev1) = store.insert_extracted("c:\\a.exe".to_string(), Some(make_icon(1)));
    assert!(a1.is_some() && ev1.is_empty());

    let (b1, ev2) = store.insert_extracted("c:\\b.exe".to_string(), Some(make_icon(2)));
    assert!(b1.is_some() && ev2.is_empty());
    assert_eq!(store.len(), 2);

    // Touch `a.exe` so `b.exe` becomes the least recently used entry.
    assert!(store.get_touch("c:\\a.exe").is_some());

    // Inserting `c.exe` must evict `b.exe` while preserving `a.exe` and `c.exe`.
    let (c1, ev3) = store.insert_extracted("c:\\c.exe".to_string(), Some(make_icon(3)));
    assert!(c1.is_some());
    assert_eq!(ev3, vec!["c:\\b.exe".to_string()]);
    assert_eq!(store.len(), 2);
    assert!(store.get_touch("c:\\a.exe").is_some());
    assert!(store.get_touch("c:\\b.exe").is_none());
    assert!(store.get_touch("c:\\c.exe").is_some());

    // Identical icon pixels share the same `Arc<IconImage>` via FNV-1a content pool.
    let (d1, _) = store.insert_extracted("c:\\d.exe".to_string(), Some(make_icon(3)));
    assert!(Arc::ptr_eq(
        d1.as_ref().expect("d icon"),
        c1.as_ref().expect("c icon")
    ));
}

#[test]
fn global_lazy_icon_api_loads_system_exe_icon() {
    let cmd = PathBuf::from(r"C:\Windows\System32\cmd.exe");
    if !cmd.exists() {
        return;
    }
    let _ = get_or_request_icon_for_path(&cmd);
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut loaded = None;
    while Instant::now() < deadline {
        if let Some(icon) = get_cached_icon_for_path(&cmd) {
            loaded = Some(icon);
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        loaded.is_some(),
        "global lazy icon API must extract cmd.exe icon asynchronously"
    );
    assert!(cached_global_icon_count() >= 1);
    assert!(cached_global_icon_count() <= MAX_CACHED_ICONS);
}
