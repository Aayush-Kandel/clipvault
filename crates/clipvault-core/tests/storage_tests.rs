use std::fs;
use std::path::PathBuf;

use clipvault_core::storage::{
    list_libraries, restore_library, ClipKind, InsertOutcome, Library, ListQuery,
};

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "clipvault-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn stores_lists_and_searches_text_in_wal_mode() {
    let root = temp_root("store");
    let lib = Library::open(&root, "default").unwrap();
    let st = lib.storage();

    assert!(st.insert_text("hello world", Some("notepad.exe")).unwrap().was_new());
    assert!(st.insert_text("goodbye moon", None).unwrap().was_new());
    assert_eq!(st.count().unwrap(), 2);

    let recent = st.list(&ListQuery::recent(10)).unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].preview, "goodbye moon");

    let hits = st
        .list(&ListQuery {
            search: Some("hello".into()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].content.as_deref(), Some("hello world"));
    assert_eq!(hits[0].source_app.as_deref(), Some("notepad.exe"));

    // Prefix search through FTS5.
    let prefix = st
        .list(&ListQuery {
            search: Some("good".into()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(prefix.len(), 1);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn duplicate_capture_bumps_instead_of_creating_a_second_row() {
    let root = temp_root("dedupe");
    let lib = Library::open(&root, "default").unwrap();
    let st = lib.storage();

    let first = st.insert_text("same payload", None).unwrap();
    assert!(first.was_new());
    st.insert_text("other", None).unwrap();
    let again = st.insert_text("same payload", None).unwrap();

    match again {
        InsertOutcome::Duplicate(item) => assert_eq!(item.id, first.item().id),
        InsertOutcome::Inserted(_) => panic!("expected a deduplicated insert"),
    }
    assert_eq!(st.count().unwrap(), 2);
    assert_eq!(st.list(&ListQuery::recent(1)).unwrap()[0].content.as_deref(), Some("same payload"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn images_live_in_the_blob_store_and_are_reclaimed_on_delete() {
    let root = temp_root("blobs");
    let lib = Library::open(&root, "default").unwrap();
    let st = lib.storage();

    let png = b"\x89PNG\r\n\x1a\nfake-image-bytes".to_vec();
    let outcome = st.insert_image(&png, 640, 480, Some("mspaint.exe")).unwrap();
    let item = outcome.item().clone();
    assert!(outcome.was_new());
    assert_eq!(item.kind, ClipKind::Image);
    assert!(item.preview.contains("640×480"));

    let hash = item.blob_hash.clone().expect("image items carry a blob hash");
    assert!(st.blob_store().contains(&hash));
    let stored = st.blob_store().get(&hash).unwrap();
    assert_eq!(stored, png);

    // Capturing identical bytes deduplicates and keeps a single blob.
    let dup = st.insert_image(&png, 640, 480, None).unwrap();
    assert!(!dup.was_new());
    assert_eq!(st.live_blob_hashes().unwrap().len(), 1);

    st.delete(item.id).unwrap();
    assert!(!st.blob_store().contains(&hash), "orphaned blob should be removed");
    assert_eq!(st.count().unwrap(), 0);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn pinned_items_survive_clear_and_pruning() {
    let root = temp_root("pin");
    let lib = Library::open(&root, "default").unwrap();
    let st = lib.storage();

    let keep = st.insert_text("keep me", None).unwrap().item().clone();
    let drop_me = st.insert_text("drop me", None).unwrap().item().clone();
    st.set_pinned(keep.id, true).unwrap();

    // Force the unreferenced item into the past so pruning targets it.
    st.prune_before(clipvault_core::storage::now_ms()).unwrap();
    assert_eq!(st.count().unwrap(), 1);
    assert_eq!(st.get(keep.id).unwrap().unwrap().pinned, true);
    assert!(st.get(drop_me.id).unwrap().is_none());

    let recent = st.list(&ListQuery::recent(10)).unwrap();
    assert_eq!(recent.len(), 1);

    st.clear(true).unwrap();
    assert_eq!(st.count().unwrap(), 1, "pinned item must survive clear");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn backup_and_restore_round_trip_without_silent_overwrites() {
    let root = temp_root("backup");
    let lib = Library::open(&root, "default").unwrap();
    lib.storage().insert_text("backed up text", None).unwrap();
    lib.storage()
        .insert_image(b"\x89PNG\r\n\x1a\nbytes", 10, 10, None)
        .unwrap();

    let backup_dir = root.join("backup-1");
    let report = lib.backup(&backup_dir, false).unwrap();
    assert_eq!(report.items, 2);
    assert_eq!(report.blobs, 1);
    assert!(backup_dir.join("library.db").exists());

    // Second backup to the same target must be refused.
    assert!(lib.backup(&backup_dir, false).is_err());

    let restored_root = root.join("restored");
    fs::create_dir_all(&restored_root).unwrap();
    let (items, blobs) = restore_library(&restored_root, &backup_dir, "restored", false).unwrap();
    assert_eq!((items, blobs), (2, 1));

    let restored = Library::open(&restored_root, "restored").unwrap();
    assert_eq!(restored.storage().count().unwrap(), 2);
    assert_eq!(restored.name(), "restored");
    let found = restored
        .storage()
        .list(&ListQuery {
            search: Some("backed".into()),
            limit: 5,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(found.len(), 1);

    // The database is still open here, which Windows reports as a locked file.
    assert!(restore_library(&restored_root, &backup_dir, "restored", false).is_err());
    drop(restored);

    // Restoring over an existing library requires explicit permission.
    assert!(restore_library(&restored_root, &backup_dir, "restored", false).is_err());
    assert!(restore_library(&restored_root, &backup_dir, "restored", true).is_ok());

    assert_eq!(list_libraries(&restored_root), vec!["restored".to_string()]);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn wal_and_fts_survive_reopen() {
    let root = temp_root("reopen");
    {
        let lib = Library::open(&root, "default").unwrap();
        lib.storage().insert_text("persisted entry", None).unwrap();
        lib.storage().checkpoint().unwrap();
    }
    let lib = Library::open(&root, "default").unwrap();
    let hits = lib
        .storage()
        .list(&ListQuery {
            search: Some("persisted".into()),
            limit: 5,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(lib.storage().integrity_check().unwrap());

    let _ = fs::remove_dir_all(&root);
}
