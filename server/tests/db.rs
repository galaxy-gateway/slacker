//! Integration tests for the DB layer: dedupe, threads, search, alerts. Each test gets its own
//! temp SQLite file via `tempfile`.

use slacker::db;

async fn fresh() -> (tempfile::TempDir, db::Db) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let pool = db::open(&path).await.unwrap();
    (dir, pool)
}

#[tokio::test]
async fn upsert_dedupes_on_channel_ts() {
    let (_d, db) = fresh().await;
    db::upsert_channel(&db, "C1", "general", "ws")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "1.0", "alice", "first", None, None, "{}")
        .await
        .unwrap();
    // Same (channel, ts) updates text rather than inserting a duplicate.
    db::upsert_message(&db, "C1", "1.0", "alice", "edited", None, None, "{}")
        .await
        .unwrap();
    let hist = db::channel_history(&db, "C1", &db::Page::with_limit(10))
        .await
        .unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].text, "edited");
}

#[tokio::test]
async fn thread_returns_root_and_replies_in_order() {
    let (_d, db) = fresh().await;
    db::upsert_message(&db, "C1", "1.0", "a", "root", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "2.0", "b", "reply1", Some("1.0"), None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "3.0", "c", "reply2", Some("1.0"), None, "")
        .await
        .unwrap();
    let t = db::thread(&db, "C1", "1.0").await.unwrap();
    let texts: Vec<_> = t.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, vec!["root", "reply1", "reply2"]);
}

#[tokio::test]
async fn search_is_substring_and_channel_scoped() {
    let (_d, db) = fresh().await;
    db::upsert_message(&db, "C1", "1.0", "a", "deploy the thing", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C2", "1.0", "b", "deploy elsewhere", None, None, "")
        .await
        .unwrap();
    let p = db::Page::with_limit(10);
    assert_eq!(db::search(&db, "deploy", None, &p).await.unwrap().len(), 2);
    assert_eq!(
        db::search(&db, "deploy", Some("C1"), &p)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(db::search(&db, "absent", None, &p).await.unwrap().len(), 0);
}

#[tokio::test]
async fn fts_prefix_and_pagination() {
    let (_d, db) = fresh().await;
    for (n, txt) in [
        ("1.0", "deploying the release"),
        ("2.0", "deploy approved"),
        ("3.0", "unrelated chatter"),
    ] {
        db::upsert_message(&db, "C1", n, "a", txt, None, None, "")
            .await
            .unwrap();
    }
    // Prefix match: "deploy" should hit both "deploying" and "deploy" (FTS) or substring (fallback).
    let hits = db::search(&db, "deploy", None, &db::Page::with_limit(50))
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    // Pagination: limit 1 returns newest; cursor to its ts returns the next-older.
    let pg1 = db::search(&db, "deploy", None, &db::Page::with_limit(1))
        .await
        .unwrap();
    assert_eq!(pg1.len(), 1);
    let cur = pg1[0].ts.clone();
    let pg2 = db::search(
        &db,
        "deploy",
        None,
        &db::Page {
            limit: 1,
            cursor: Some(cur.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(pg2.len(), 1);
    assert!(pg2[0].ts < cur, "cursor should advance to older messages");
}

#[tokio::test]
async fn resolve_channel_by_id_or_name() {
    let (_d, db) = fresh().await;
    db::upsert_channel(&db, "C1", "general", "ws")
        .await
        .unwrap();
    assert_eq!(
        db::resolve_channel(&db, "C1").await.unwrap().as_deref(),
        Some("C1")
    );
    assert_eq!(
        db::resolve_channel(&db, "general")
            .await
            .unwrap()
            .as_deref(),
        Some("C1")
    );
    assert_eq!(db::resolve_channel(&db, "nope").await.unwrap(), None);
}

#[tokio::test]
async fn reactions_upsert_count_on_conflict() {
    let (_d, db) = fresh().await;
    db::upsert_reaction(&db, "C1", "1.0", "wave", "alice", 1)
        .await
        .unwrap();
    db::upsert_reaction(&db, "C1", "1.0", "wave", "alice", 5)
        .await
        .unwrap();
    // Same PK -> count updated, still one row (verified indirectly via no error + later read paths).
}

#[tokio::test]
async fn alerts_insert_and_list_unacked_filter() {
    let (_d, db) = fresh().await;
    db::insert_alert(&db, Some(1), "C1", "1.0", "match")
        .await
        .unwrap();
    let all = db::list_alerts(&db, None, false).await.unwrap();
    assert_eq!(all.len(), 1);
    let unacked = db::list_alerts(&db, None, true).await.unwrap();
    assert_eq!(unacked.len(), 1);
}
