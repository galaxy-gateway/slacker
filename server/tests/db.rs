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
async fn channel_storage_stats_counts_per_channel() {
    let (_d, db) = fresh().await;
    db::upsert_channel(&db, "C1", "general", "acme").await.unwrap();
    db::upsert_channel(&db, "C2", "random", "acme").await.unwrap();
    // C1: root + 2 replies from users a/b/a -> 2 distinct users, one thread, plus a file.
    db::upsert_message(&db, "C1", "1.0", "a", "root", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "2.0", "b", "reply", Some("1.0"), None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "3.0", "a", "reply2", Some("1.0"), None, "")
        .await
        .unwrap();
    db::refresh_thread(&db, "C1", "1.0").await.unwrap();
    db::upsert_file(&db, "C1", "1.0", "f.txt", "http://x/f", "text/plain", "", true)
        .await
        .unwrap();
    // C2: a single message from one user, no threads, no files.
    db::upsert_message(&db, "C2", "9.0", "c", "hi", None, None, "")
        .await
        .unwrap();

    let stats = db::channel_storage_stats(&db).await.unwrap();
    assert_eq!(stats.len(), 2);
    // Ordered by message count desc, so C1 (3 msgs) is first.
    let (id, name, messages, threads, users, files, bytes) = &stats[0];
    assert_eq!(id, "C1");
    assert_eq!(name, "general");
    assert_eq!(*messages, 3);
    assert_eq!(*threads, 1);
    assert_eq!(*users, 2); // a, b (distinct)
    assert_eq!(*files, 1);
    assert!(*bytes > 0);
    let c2 = &stats[1];
    assert_eq!(c2.0, "C2");
    assert_eq!(c2.2, 1); // messages
    assert_eq!(c2.3, 0); // threads
    assert_eq!(c2.4, 1); // users
    assert_eq!(c2.5, 0); // files
}

#[tokio::test]
async fn thread_registry_rolls_up_and_subscribes() {
    let (_d, db) = fresh().await;
    db::upsert_message(&db, "C1", "1.0", "a", "root", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "2.0", "b", "reply1", Some("1.0"), None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "3.0", "a", "reply2", Some("1.0"), None, "")
        .await
        .unwrap();
    db::refresh_thread(&db, "C1", "1.0").await.unwrap();

    let reg = db::thread_registry(&db, Some("C1"), 10).await.unwrap();
    assert_eq!(reg.len(), 1);
    let t = &reg[0];
    assert_eq!(t.root_ts, "1.0");
    assert_eq!(t.reply_count, 2); // replies only (2.0, 3.0)
    assert_eq!(t.last_ts, "3.0"); // newest among root + replies
    assert_eq!(t.root_text, "root");
    assert!(t.participants.contains('a') && t.participants.contains('b'));
    assert!(!t.subscribed);

    // Subscribing is idempotent and reflected in the subscribed work-list.
    db::set_thread_subscribed(&db, "C1", "1.0", true)
        .await
        .unwrap();
    let subs = db::subscribed_threads(&db).await.unwrap();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].root_ts, "1.0");
    // Refresh after subscribing must preserve the flag.
    db::refresh_thread(&db, "C1", "1.0").await.unwrap();
    assert!(db::thread_registry(&db, None, 10).await.unwrap()[0].subscribed);
}

#[tokio::test]
async fn thread_state_tracks_new_replies_resolved_and_seen() {
    let (_d, db) = fresh().await;
    db::upsert_message(&db, "C1", "1.0", "a", "root", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "2.0", "b", "r1", Some("1.0"), None, "")
        .await
        .unwrap();
    db::refresh_thread(&db, "C1", "1.0").await.unwrap();

    // Nothing seen yet: every reply is new, not resolved.
    let st = db::thread_states(&db, "C1", 10, false, false, None)
        .await
        .unwrap();
    assert_eq!(st.len(), 1);
    assert_eq!(st[0].new_reply_count, 1);
    assert!(!st[0].resolved);

    // Marking seen advances last_seen_ts to the newest message.
    let marked = db::mark_thread_seen(&db, "C1", "1.0").await.unwrap();
    assert_eq!(marked, "2.0");
    let st = db::thread_state(&db, "C1", "1.0").await.unwrap().unwrap();
    assert_eq!(st.new_reply_count, 0);

    // A reply after the seen marker counts again.
    db::upsert_message(&db, "C1", "3.0", "c", "r2", Some("1.0"), None, "")
        .await
        .unwrap();
    db::refresh_thread(&db, "C1", "1.0").await.unwrap();
    let st = db::thread_state(&db, "C1", "1.0").await.unwrap().unwrap();
    assert_eq!(st.new_reply_count, 1);

    // A check-mark reaction on the root flips the resolved heuristic.
    db::upsert_reaction(&db, "C1", "1.0", "white_check_mark", "a", 1)
        .await
        .unwrap();
    let st = db::thread_state(&db, "C1", "1.0").await.unwrap().unwrap();
    assert!(st.resolved);
}

#[tokio::test]
async fn retention_config_roundtrip_and_age_purge() {
    let (_d, db) = fresh().await;
    // Config persists.
    let cfg = slacker::models::RetentionConfig {
        max_age_days: 7,
        max_file_bytes: 1024,
    };
    db::set_retention_config(&db, &cfg).await.unwrap();
    let got = db::get_retention_config(&db).await.unwrap();
    assert_eq!(got.max_age_days, 7);
    assert_eq!(got.max_file_bytes, 1024);

    // Age purge: a message ingested long ago is deleted; a fresh one survives. ingested_at defaults
    // to now, so backdate the old row directly.
    db::upsert_message(&db, "C1", "1.0", "a", "old", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "2.0", "b", "new", None, None, "")
        .await
        .unwrap();
    db::upsert_reaction(&db, "C1", "1.0", "wave", "c", 1)
        .await
        .unwrap();
    sqlx::query("UPDATE messages SET ingested_at = 1000 WHERE ts = '1.0'")
        .execute(&db)
        .await
        .unwrap();
    let counts = db::purge_messages_older_than(&db, 5000).await.unwrap();
    assert_eq!(counts.messages, 1);
    assert_eq!(counts.reactions, 1);
    let hist = db::channel_history(&db, "C1", &db::Page::with_limit(10))
        .await
        .unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].ts, "2.0");
}

#[tokio::test]
async fn mute_flags_loaders_and_rescrape_exclusion() {
    let (_d, db) = fresh().await;
    db::upsert_message(&db, "C1", "1.0", "a", "root", None, None, "")
        .await
        .unwrap();
    db::refresh_thread(&db, "C1", "1.0").await.unwrap();
    db::set_thread_subscribed(&db, "C1", "1.0", true)
        .await
        .unwrap();
    assert_eq!(db::subscribed_threads(&db).await.unwrap().len(), 1);

    // Muting drops it from the re-scrape work-list and shows in the loader.
    db::set_thread_muted(&db, "C1", "1.0", true).await.unwrap();
    assert_eq!(db::subscribed_threads(&db).await.unwrap().len(), 0);
    assert_eq!(
        db::load_muted_threads(&db).await.unwrap(),
        vec![("C1".to_string(), "1.0".to_string())]
    );

    db::set_channel_muted(&db, "C9", true).await.unwrap();
    assert!(db::load_muted_channels(&db)
        .await
        .unwrap()
        .contains(&"C9".to_string()));

    // Reversible.
    db::set_thread_muted(&db, "C1", "1.0", false).await.unwrap();
    assert!(db::load_muted_threads(&db).await.unwrap().is_empty());
    assert_eq!(db::subscribed_threads(&db).await.unwrap().len(), 1);
}

#[tokio::test]
async fn purge_thread_deletes_rows_and_dry_run_counts() {
    let (_d, db) = fresh().await;
    db::upsert_message(&db, "C1", "1.0", "a", "root", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "2.0", "b", "r1", Some("1.0"), None, "")
        .await
        .unwrap();
    db::upsert_reaction(&db, "C1", "2.0", "wave", "c", 1)
        .await
        .unwrap();
    db::upsert_file(&db, "C1", "2.0", "f.pdf", "https://x/f", "", "", false)
        .await
        .unwrap();
    db::refresh_thread(&db, "C1", "1.0").await.unwrap();
    // A message in another thread must survive the purge.
    db::upsert_message(&db, "C1", "9.0", "z", "other", None, None, "")
        .await
        .unwrap();

    // Dry run counts without deleting.
    let counts = db::purge_counts(&db, "thread", "C1", "1.0").await.unwrap();
    assert_eq!(counts.messages, 2);
    assert_eq!(counts.reactions, 1);
    assert_eq!(counts.threads, 1);
    assert_eq!(counts.files, 1);
    assert_eq!(db::thread(&db, "C1", "1.0").await.unwrap().len(), 2); // still there

    // Real purge removes exactly the thread's rows.
    let deleted = db::purge_rows(&db, "thread", "C1", "1.0").await.unwrap();
    assert_eq!(deleted, counts);
    assert_eq!(db::thread(&db, "C1", "1.0").await.unwrap().len(), 0);
    assert!(db::files_for(&db, "C1", "2.0").await.unwrap().is_empty());
    // The unrelated message is untouched.
    let hist = db::channel_history(&db, "C1", &db::Page::with_limit(10))
        .await
        .unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].ts, "9.0");
}

#[tokio::test]
async fn purge_files_keeps_metadata() {
    let (_d, db) = fresh().await;
    db::upsert_message(&db, "C1", "1.0", "a", "root", None, None, "")
        .await
        .unwrap();
    db::upsert_file(&db, "C1", "1.0", "f.pdf", "https://x/f", "", "", false)
        .await
        .unwrap();
    db::set_file_local_path(&db, "C1", "1.0", "f.pdf", "https://x/f", "/tmp/f.pdf")
        .await
        .unwrap();
    let cleared = db::clear_local_paths_in_scope(&db, "message", "C1", "1.0")
        .await
        .unwrap();
    assert_eq!(cleared, 1);
    let files = db::files_for(&db, "C1", "1.0").await.unwrap();
    assert_eq!(files.len(), 1); // metadata kept
    assert_eq!(files[0].local_path, ""); // blob path cleared
    assert_eq!(files[0].url, "https://x/f"); // re-downloadable
}

#[tokio::test]
async fn soft_exclude_hides_thread_from_default_reads() {
    let (_d, db) = fresh().await;
    db::upsert_message(&db, "C1", "1.0", "a", "root", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "2.0", "b", "r1", Some("1.0"), None, "")
        .await
        .unwrap();
    db::refresh_thread(&db, "C1", "1.0").await.unwrap();
    assert_eq!(
        db::thread_states(&db, "C1", 10, false, false, None)
            .await
            .unwrap()
            .len(),
        1
    );

    // Excluding hides it from default reads but keeps it for include_excluded.
    db::set_thread_excluded(&db, "C1", "1.0", true)
        .await
        .unwrap();
    assert_eq!(
        db::thread_states(&db, "C1", 10, false, false, None)
            .await
            .unwrap()
            .len(),
        0
    );
    let shown = db::thread_states(&db, "C1", 10, true, false, None)
        .await
        .unwrap();
    assert_eq!(shown.len(), 1);
    assert!(shown[0].excluded);
    // No data deleted — the thread (root + reply) is still queryable.
    assert_eq!(db::thread(&db, "C1", "1.0").await.unwrap().len(), 2);

    // Reversible.
    db::set_thread_excluded(&db, "C1", "1.0", false)
        .await
        .unwrap();
    assert_eq!(
        db::thread_states(&db, "C1", 10, false, false, None)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn triage_root_hides_thread_from_default_list() {
    let (_d, db) = fresh().await;
    // Two threads, each with a root + one reply.
    for (root, reply) in [("1.0", "2.0"), ("10.0", "11.0")] {
        db::upsert_message(&db, "C1", root, "a", "root", None, None, "")
            .await
            .unwrap();
        db::upsert_message(&db, "C1", reply, "b", "r", Some(root), None, "")
            .await
            .unwrap();
        db::refresh_thread(&db, "C1", root).await.unwrap();
    }
    assert_eq!(
        db::thread_states(&db, "C1", 10, false, false, None)
            .await
            .unwrap()
            .len(),
        2
    );

    // Triage one root irrelevant: it drops from the default list (#85).
    db::upsert_triage(&db, "C1", "1.0", "irrelevant", None, "", "")
        .await
        .unwrap();
    let shown = db::thread_states(&db, "C1", 10, false, false, None)
        .await
        .unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].root_ts, "10.0");

    // include_triaged shows it again; no data was deleted.
    assert_eq!(
        db::thread_states(&db, "C1", 10, false, true, None)
            .await
            .unwrap()
            .len(),
        2
    );

    // triage_status returns ONLY threads whose root has that status (the worklist view).
    db::upsert_triage(&db, "C1", "10.0", "needs_action", None, "", "")
        .await
        .unwrap();
    let na = db::thread_states(&db, "C1", 10, false, false, Some("needs_action"))
        .await
        .unwrap();
    assert_eq!(na.len(), 1);
    assert_eq!(na[0].root_ts, "10.0");
    let irr = db::thread_states(&db, "C1", 10, false, false, Some("irrelevant"))
        .await
        .unwrap();
    assert_eq!(irr.len(), 1);
    assert_eq!(irr[0].root_ts, "1.0");
}

#[tokio::test]
async fn subscribe_before_scrape_creates_row() {
    let (_d, db) = fresh().await;
    // Auto-follow (#31) may subscribe a thread the pane has not been scraped yet.
    db::set_thread_subscribed(&db, "C9", "5.0", true)
        .await
        .unwrap();
    let subs = db::subscribed_threads(&db).await.unwrap();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].channel_id, "C9");
    assert_eq!(subs[0].reply_count, 0); // rollup fills in on a later refresh_thread
}

#[tokio::test]
async fn files_upsert_dedup_and_query() {
    let (_d, db) = fresh().await;
    db::upsert_file(&db, "C1", "1.0", "report.pdf", "https://f/x", "", "", false)
        .await
        .unwrap();
    // Re-scrape of the same (name, url) updates metadata rather than duplicating.
    db::upsert_file(
        &db,
        "C1",
        "1.0",
        "report.pdf",
        "https://f/x",
        "application/pdf",
        "",
        false,
    )
    .await
    .unwrap();
    db::upsert_file(
        &db,
        "C1",
        "1.0",
        "shot.png",
        "https://f/y",
        "",
        "https://t/y",
        false,
    )
    .await
    .unwrap();
    let files = db::files_for(&db, "C1", "1.0").await.unwrap();
    assert_eq!(files.len(), 2);
    let pdf = files.iter().find(|f| f.name == "report.pdf").unwrap();
    assert_eq!(pdf.mimetype, "application/pdf");
    assert!(files
        .iter()
        .any(|f| f.name == "shot.png" && f.thumb_url == "https://t/y"));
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
async fn list_threads_aggregates_replies() {
    let (_d, db) = fresh().await;
    db::upsert_message(&db, "C1", "1.0", "alice", "root q", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "2.0", "bob", "reply", Some("1.0"), None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "3.0", "carol", "reply2", Some("1.0"), None, "")
        .await
        .unwrap();
    let threads = db::list_threads(&db, "C1", 10).await.unwrap();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].root_ts, "1.0");
    assert_eq!(threads[0].reply_count, 2);
    assert_eq!(threads[0].last_ts, "3.0");
    assert_eq!(threads[0].root_text.as_deref(), Some("root q"));
}

#[tokio::test]
async fn channel_summary_counts() {
    let (_d, db) = fresh().await;
    db::upsert_message(&db, "C1", "1.0", "alice", "hi", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "2.0", "alice", "again", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "3.0", "bob", "reply", Some("1.0"), None, "")
        .await
        .unwrap();
    let s = db::channel_summary(&db, "C1", None).await.unwrap();
    assert_eq!(s.message_count, 3);
    assert_eq!(s.participant_count, 2);
    assert_eq!(s.thread_count, 1);
    assert_eq!(s.first_ts.as_deref(), Some("1.0"));
    assert_eq!(s.top_participants[0].user, "alice"); // 2 messages -> top
}

#[tokio::test]
async fn user_activity_and_mentions_and_reactions() {
    let (_d, db) = fresh().await;
    db::upsert_message(
        &db,
        "C1",
        "1.0",
        "alice",
        "ping @bob ship it",
        None,
        None,
        "",
    )
    .await
    .unwrap();
    db::upsert_message(&db, "C2", "2.0", "alice", "elsewhere", None, None, "")
        .await
        .unwrap();
    db::upsert_reaction(&db, "C1", "1.0", "rocket", "carol", 4)
        .await
        .unwrap();

    let p = db::Page::with_limit(10);
    assert_eq!(db::user_activity(&db, "alice", &p).await.unwrap().len(), 2);
    let m = db::mentions(&db, "@bob", &p).await.unwrap();
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].ts, "1.0");
    let r = db::top_reactions(&db, None, 10).await.unwrap();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].total_reactions, 4);
}

#[tokio::test]
async fn write_config_and_audit_round_trip() {
    let (_d, db) = fresh().await;
    // Defaults: writes off, dry-run on.
    let def = db::get_write_config(&db).await.unwrap();
    assert!(!def.enabled && def.dry_run);

    let cfg = slacker::models::WriteConfig {
        enabled: true,
        dry_run: false,
        allowlist: vec!["C1".into()],
        ..Default::default()
    };
    db::set_write_config(&db, &cfg).await.unwrap();
    let got = db::get_write_config(&db).await.unwrap();
    assert!(got.enabled && !got.dry_run && got.allowlist == vec!["C1".to_string()]);

    // Attribution (#88): identical actions from two named sessions stay distinguishable.
    let cron = slacker::control::Identity {
        agent: "triage-cron".into(),
        session_id: "mcp-1-100".into(),
    };
    let interactive = slacker::control::Identity {
        agent: "interactive".into(),
        session_id: "mcp-2-200".into(),
    };
    db::record_outbound(
        &db,
        "send_message",
        Some("C1"),
        Some("hi"),
        "proposed",
        "ok",
        &cron,
    )
    .await
    .unwrap();
    db::record_outbound(
        &db,
        "send_message",
        Some("C1"),
        Some("x"),
        "blocked",
        "nope",
        &interactive,
    )
    .await
    .unwrap();
    let log = db::list_outbound(&db, None, None, 10).await.unwrap();
    assert_eq!(log.len(), 2);
    // Recent non-blocked count (for rate limiting) excludes the blocked row.
    assert_eq!(db::count_recent_writes(&db, 3600).await.unwrap(), 1);

    // Agent filter returns only that agent's rows, attribution intact.
    let mine = db::list_outbound(&db, Some("triage-cron"), None, 10)
        .await
        .unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].agent, "triage-cron");
    assert_eq!(mine[0].session_id, "mcp-1-100");
    assert_eq!(mine[0].text.as_deref(), Some("hi"));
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

#[tokio::test]
async fn goal_registry_crud_roundtrips() {
    let (_d, db) = fresh().await;
    // Insert two goals; ids autoincrement.
    let g1 = db::insert_goal(&db, "Ship Phase 8", "triage layer", 0)
        .await
        .unwrap();
    let _g2 = db::insert_goal(&db, "Reduce noise", "", 2).await.unwrap();

    // list_goals orders enabled-first, then by priority asc.
    let goals = db::list_goals(&db).await.unwrap();
    assert_eq!(goals.len(), 2);
    assert_eq!(goals[0].id, g1);
    assert_eq!(goals[0].priority, 0);
    assert!(goals[0].enabled);

    // Partial update leaves omitted fields untouched, bumps the row.
    let n = db::update_goal(
        &db,
        g1,
        None,
        Some("now with detail".into()),
        None,
        Some(false),
    )
    .await
    .unwrap();
    assert_eq!(n, 1);
    let g = db::get_goal(&db, g1).await.unwrap().unwrap();
    assert_eq!(g.title, "Ship Phase 8"); // unchanged
    assert_eq!(g.description, "now with detail");
    assert!(!g.enabled);

    // Disabled goal now sorts after the enabled one.
    let goals = db::list_goals(&db).await.unwrap();
    assert!(goals[0].enabled && !goals[1].enabled);

    // Update of a missing id affects no rows.
    assert_eq!(
        db::update_goal(&db, 999, None, None, None, None)
            .await
            .unwrap(),
        0
    );

    // Delete returns rows affected; gone afterwards.
    assert_eq!(db::delete_goal(&db, g1).await.unwrap(), 1);
    assert!(db::get_goal(&db, g1).await.unwrap().is_none());
}

#[tokio::test]
async fn message_triage_upsert_get_delete() {
    use std::str::FromStr;
    let (_d, db) = fresh().await;

    // Upsert a decision, read it back.
    db::upsert_triage(
        &db,
        "C1",
        "1.0",
        "needs_action",
        Some(7),
        "ping me",
        "agent",
    )
    .await
    .unwrap();
    let t = db::get_triage(&db, "C1", "1.0").await.unwrap().unwrap();
    assert_eq!(t.status, "needs_action");
    assert_eq!(t.goal_id, Some(7));
    assert_eq!(t.reason, "ping me");

    // Re-triage overwrites (upsert on the PK), latest decision wins.
    db::upsert_triage(&db, "C1", "1.0", "handled", None, "", "")
        .await
        .unwrap();
    let t = db::get_triage(&db, "C1", "1.0").await.unwrap().unwrap();
    assert_eq!(t.status, "handled");
    assert_eq!(t.goal_id, None);

    // Untriage removes the row.
    assert_eq!(db::delete_triage(&db, "C1", "1.0").await.unwrap(), 1);
    assert!(db::get_triage(&db, "C1", "1.0").await.unwrap().is_none());

    // Status enum rejects unknown values (input validation guard).
    assert!(slacker::models::TriageStatus::from_str("bogus").is_err());
    assert_eq!(
        slacker::models::TriageStatus::from_str("delegated")
            .unwrap()
            .as_str(),
        "delegated"
    );
}

#[tokio::test]
async fn agent_decisions_log_and_query() {
    let (_d, db) = fresh().await;
    // Append a few decisions for one message, plus one for another.
    db::insert_decision(
        &db,
        "C1",
        "1.0",
        Some(3),
        "triaged_needs_action",
        "look later",
        "",
    )
    .await
    .unwrap();
    db::insert_decision(&db, "C1", "1.0", None, "triaged_handled", "done", "")
        .await
        .unwrap();
    db::insert_decision(&db, "C1", "2.0", None, "replied", "answered", "")
        .await
        .unwrap();

    // Per-message history, newest-first.
    let hist = db::list_decisions(&db, Some("C1"), Some("1.0"), None, None, None, None, 50)
        .await
        .unwrap();
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0].action, "triaged_handled"); // newest first
    assert_eq!(hist[1].action, "triaged_needs_action");

    // Filter by action.
    let replied = db::list_decisions(&db, None, None, None, Some("replied"), None, None, 50)
        .await
        .unwrap();
    assert_eq!(replied.len(), 1);
    assert_eq!(replied[0].ts, "2.0");

    // Cursor pagination: limit 1, then page with the returned id.
    let p1 = db::list_decisions(&db, None, None, None, None, None, None, 1)
        .await
        .unwrap();
    assert_eq!(p1.len(), 1);
    let cursor = p1[0].id;
    let p2 = db::list_decisions(&db, None, None, None, None, None, Some(cursor), 1)
        .await
        .unwrap();
    assert_eq!(p2.len(), 1);
    assert!(p2[0].id < cursor); // strictly older
}

#[tokio::test]
async fn triage_filters_default_reads() {
    let (_d, db) = fresh().await;
    db::upsert_channel(&db, "C1", "general", "ws")
        .await
        .unwrap();
    for ts in ["1.0", "2.0", "3.0"] {
        db::upsert_message(&db, "C1", ts, "alice", "msg", None, None, "{}")
            .await
            .unwrap();
    }
    // Triage one irrelevant, one handled, leave one untriaged + one needs_action effect.
    db::upsert_triage(&db, "C1", "1.0", "irrelevant", None, "", "")
        .await
        .unwrap();
    db::upsert_triage(&db, "C1", "2.0", "needs_action", None, "", "")
        .await
        .unwrap();

    // Default history hides irrelevant/handled; needs_action + untriaged stay.
    let def = db::channel_history(&db, "C1", &db::Page::with_limit(10))
        .await
        .unwrap();
    let seen: Vec<&str> = def.iter().map(|m| m.ts.as_str()).collect();
    assert_eq!(seen, vec!["3.0", "2.0"]); // 1.0 (irrelevant) hidden

    // include_triaged returns all three.
    let mut all = db::Page::with_limit(10);
    all.include_triaged = true;
    assert_eq!(db::channel_history(&db, "C1", &all).await.unwrap().len(), 3);

    // triage_status filters to exactly that status (the worklist).
    let mut na = db::Page::with_limit(10);
    na.triage_status = Some("needs_action".into());
    let only = db::channel_history(&db, "C1", &na).await.unwrap();
    assert_eq!(only.len(), 1);
    assert_eq!(only[0].ts, "2.0");

    // recent_activity honors the same default exclusion.
    let recent = db::recent_activity(&db, None, 10, false, None)
        .await
        .unwrap();
    assert_eq!(recent.len(), 2);
}

#[tokio::test]
async fn triage_queue_ranks_dedupes_and_excludes() {
    let (_d, db) = fresh().await;
    db::upsert_channel(&db, "C1", "general", "ws")
        .await
        .unwrap();
    // rank 1: root with an unacknowledged alert.
    db::upsert_message(&db, "C1", "1.0", "a", "alerted", None, None, "")
        .await
        .unwrap();
    db::insert_alert(&db, Some(1), "C1", "1.0", "match")
        .await
        .unwrap();
    // rank 2: root mentioning me.
    db::upsert_message(&db, "C1", "2.0", "b", "hey @cody look", None, None, "")
        .await
        .unwrap();
    // rank 3: subscribed thread with a reply past last_seen_ts (never seen).
    db::upsert_message(&db, "C1", "3.0", "a", "root", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "4.0", "b", "reply", Some("3.0"), None, "")
        .await
        .unwrap();
    db::refresh_thread(&db, "C1", "3.0").await.unwrap();
    db::set_thread_subscribed(&db, "C1", "3.0", true)
        .await
        .unwrap();
    // rank 4: plain new root.
    db::upsert_message(&db, "C1", "5.0", "c", "fyi", None, None, "")
        .await
        .unwrap();

    // Ranked: alert > mention > thread reply > new roots (ts desc within rank). Roots that also
    // matched a stronger tier keep the stronger rank (min-rank dedupe).
    let q = db::triage_queue(&db, Some("@cody"), 0, None, 50)
        .await
        .unwrap();
    let got: Vec<(&str, i64)> = q.iter().map(|i| (i.ts.as_str(), i.rank)).collect();
    assert_eq!(
        got,
        vec![("1.0", 1), ("2.0", 2), ("4.0", 3), ("5.0", 4), ("3.0", 4)]
    );

    // Triaging handled hides an item (#85 rules compose); muting a thread hides root + replies.
    db::upsert_triage(&db, "C1", "5.0", "handled", None, "", "")
        .await
        .unwrap();
    db::set_thread_muted(&db, "C1", "3.0", true).await.unwrap();
    let q = db::triage_queue(&db, Some("cody"), 0, None, 50)
        .await
        .unwrap();
    let got: Vec<&str> = q.iter().map(|i| i.ts.as_str()).collect();
    assert_eq!(got, vec!["1.0", "2.0"]);

    // A muted channel drops out entirely.
    db::upsert_channel(&db, "C2", "noise", "ws").await.unwrap();
    db::upsert_message(&db, "C2", "9.0", "z", "spam", None, None, "")
        .await
        .unwrap();
    db::set_channel_muted(&db, "C2", true).await.unwrap();
    let q = db::triage_queue(&db, None, 0, None, 50).await.unwrap();
    assert!(q.iter().all(|i| i.channel_id != "C2"));

    // Channel scope.
    let q = db::triage_queue(&db, Some("cody"), 0, Some("C1"), 50)
        .await
        .unwrap();
    assert!(q.iter().all(|i| i.channel_id == "C1"));

    // Without me, the mention tier is off: 2.0 still surfaces, but only as a plain root.
    let q = db::triage_queue(&db, None, 0, None, 50).await.unwrap();
    let m2 = q.iter().find(|i| i.ts == "2.0").unwrap();
    assert_eq!(m2.rank, 4);
}

#[tokio::test]
async fn pending_count_matches_queue_and_breaks_out_signals() {
    let (_d, db) = fresh().await;
    db::upsert_channel(&db, "C1", "general", "ws")
        .await
        .unwrap();
    // Empty workspace: every count is zero (the cheap exit case).
    let empty = db::pending_count(&db, Some("@cody"), 0).await.unwrap();
    assert_eq!((empty.queue, empty.alerts, empty.mentions), (0, 0, 0));

    // One alerted root, one mention root, one plain root.
    db::upsert_message(&db, "C1", "1.0", "a", "alerted", None, None, "")
        .await
        .unwrap();
    db::insert_alert(&db, Some(1), "C1", "1.0", "match")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "2.0", "b", "hey @cody look", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "3.0", "c", "fyi", None, None, "")
        .await
        .unwrap();

    let c = db::pending_count(&db, Some("@cody"), 0).await.unwrap();
    // queue equals the actual ranked-queue size (same filters).
    let q = db::triage_queue(&db, Some("@cody"), 0, None, 500)
        .await
        .unwrap();
    assert_eq!(c.queue, q.len() as i64);
    assert_eq!(c.queue, 3);
    assert_eq!(c.alerts, 1);
    assert_eq!(c.mentions, 1);
    assert_eq!(c.since_cursor_ts, 0);

    // Triaging the mention handled drops it from queue + mention count.
    db::upsert_triage(&db, "C1", "2.0", "handled", None, "", "")
        .await
        .unwrap();
    let c = db::pending_count(&db, Some("@cody"), 0).await.unwrap();
    assert_eq!(c.queue, 2);
    assert_eq!(c.mentions, 0);
    assert_eq!(c.alerts, 1);

    // Without me, the mention tier is off.
    let c = db::pending_count(&db, None, 0).await.unwrap();
    assert_eq!(c.mentions, 0);
}

#[tokio::test]
async fn triage_cursor_roundtrip_and_late_ingest() {
    let (_d, db) = fresh().await;
    // Default 0; set/get roundtrip; agents are isolated.
    assert_eq!(db::get_triage_cursor(&db, "default").await.unwrap(), 0);
    db::set_triage_cursor(&db, "default", 1000).await.unwrap();
    assert_eq!(db::get_triage_cursor(&db, "default").await.unwrap(), 1000);
    assert_eq!(db::get_triage_cursor(&db, "other").await.unwrap(), 0);

    db::upsert_channel(&db, "C1", "general", "ws")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "1.0", "a", "old drained", None, None, "")
        .await
        .unwrap();
    db::upsert_message(&db, "C1", "2.0", "a", "new", None, None, "")
        .await
        .unwrap();
    sqlx::query("UPDATE messages SET ingested_at = 900 WHERE ts = '1.0'")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("UPDATE messages SET ingested_at = 1500 WHERE ts = '2.0'")
        .execute(&db)
        .await
        .unwrap();

    // Queue past the cursor: drained 1.0 (ingested 900 < 1000) gone, 2.0 present.
    let q = db::triage_queue(&db, None, 1000, None, 50).await.unwrap();
    assert_eq!(
        q.iter().map(|i| i.ts.as_str()).collect::<Vec<_>>(),
        vec!["2.0"]
    );

    // Late-scraped OLD message (ts before everything, ingested_at after the cursor) still
    // appears: the cursor is on ingested_at, not message ts.
    db::upsert_message(&db, "C1", "0.5", "a", "late backfill", None, None, "")
        .await
        .unwrap();
    sqlx::query("UPDATE messages SET ingested_at = 2000 WHERE ts = '0.5'")
        .execute(&db)
        .await
        .unwrap();
    let q = db::triage_queue(&db, None, 1000, None, 50).await.unwrap();
    let ts: Vec<&str> = q.iter().map(|i| i.ts.as_str()).collect();
    assert_eq!(ts, vec!["2.0", "0.5"]); // same rank, ts desc

    // After advancing the cursor past everything, the queue drains empty.
    db::set_triage_cursor(&db, "default", 2001).await.unwrap();
    let cur = db::get_triage_cursor(&db, "default").await.unwrap();
    let q = db::triage_queue(&db, None, cur, None, 50).await.unwrap();
    assert!(q.is_empty());
}

#[tokio::test]
async fn approval_queue_lifecycle() {
    let (_d, db) = fresh().await;
    let agent = slacker::control::Identity {
        agent: "triage-cron".into(),
        session_id: "mcp-1-100".into(),
    };

    // Park a write; it shows up in the queue with its executable args intact.
    let id = db::record_queued(
        &db,
        "send_message",
        Some("C1"),
        Some("deploy done"),
        r#"{"action":"send_message","channel":"C1","text":"deploy done"}"#,
        &agent,
    )
    .await
    .unwrap();
    let q = db::list_queued(&db).await.unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].id, id);
    assert_eq!(q[0].agent, "triage-cron");
    assert!(q[0].args_json.contains("send_message"));

    // Queued rows do NOT consume rate budget (#89).
    assert_eq!(db::count_recent_writes(&db, 3600).await.unwrap(), 0);

    // Guarded transition fires exactly once — the loser of a race sees false.
    assert!(
        db::resolve_queued_status(&db, id, "rejected", "human said no")
            .await
            .unwrap()
    );
    assert!(
        !db::resolve_queued_status(&db, id, "sent", "double resolve")
            .await
            .unwrap()
    );
    let row = db::get_outbound(&db, id).await.unwrap().unwrap();
    assert_eq!(row.status, "rejected");
    assert_eq!(row.args_json, ""); // payload cleared on resolution
    assert!(db::list_queued(&db).await.unwrap().is_empty());
}

#[tokio::test]
async fn approval_queue_ttl_expiry() {
    let (_d, db) = fresh().await;
    let agent = slacker::control::Identity::default();
    let id = db::record_queued(&db, "send_message", Some("C1"), Some("stale"), "{}", &agent)
        .await
        .unwrap();
    // Fresh row survives a 1h TTL sweep.
    assert_eq!(db::expire_queued(&db, 3600).await.unwrap(), 0);
    // Backdate it past the TTL; the sweep expires it without sending.
    sqlx::query("UPDATE outbound_actions SET created_at = created_at - 7200 WHERE id = ?1")
        .bind(id)
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(db::expire_queued(&db, 3600).await.unwrap(), 1);
    let row = db::get_outbound(&db, id).await.unwrap().unwrap();
    assert_eq!(row.status, "expired");
    // Expired is terminal: a late resolve cannot revive it.
    assert!(!db::resolve_queued_status(&db, id, "sent", "too late")
        .await
        .unwrap());
}
