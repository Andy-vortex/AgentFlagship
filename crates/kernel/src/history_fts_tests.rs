use super::*;
use rusqlite::params;

// Frozen copy of history::messages at 67d806d. Do not edit.
fn reference_messages(conn: &Connection, input: SearchInput) -> ApiResult<Vec<(Value, Option<String>)>> {
    let limit = (input.limit.floor() as i64).clamp(1, 30) as usize;
    let tokens = search_tokens(&input.query);
    let bounded = input.start.is_some() || input.end.is_some();
    if tokens.is_empty() && !bounded {
        return Ok(Vec::new());
    }
    let mut fts_hits: Vec<String> = Vec::new();
    let fts_tokens: Vec<&String> = tokens.iter().filter(|t| t.chars().count() >= 3).take(10).collect();
    if !fts_tokens.is_empty() {
        let expression = fts_tokens.iter().map(|t| format!("\"{}\"", t.replace('"', "\"\""))).collect::<Vec<_>>().join(" OR ");
        // FTS problems fall back to LIKE and in-memory scoring, as in the TypeScript kernel.
        if let Ok(mut stmt) = conn.prepare("SELECT message_id FROM messages_fts WHERE messages_fts MATCH ? LIMIT 200")
            && let Ok(rows) = stmt.query_map([&expression], |r| r.get::<_, Option<String>>(0))
        {
            for id in rows.flatten().flatten() {
                if !id.is_empty() && !fts_hits.contains(&id) {
                    fts_hits.push(id);
                }
            }
        }
    }
    let mut parts = vec!["m.type IN ('USER_TEXT', 'EXECUTION_FEEDBACK', 'PLAN_APPROVAL_CARD')".to_string()];
    let mut binds: Vec<Sql> = Vec::new();
    match (&input.workspace_path, input.cross_session) {
        (Some(path), true) => {
            parts.push("s.workspace_path = ?".into());
            binds.push(Sql::Text(path.clone()));
        }
        _ => {
            parts.push("m.session_id = ?".into());
            binds.push(Sql::Text(input.session_id.clone()));
        }
    }
    if let Some(start) = input.start {
        parts.push("m.timestamp >= ?".into());
        binds.push(Sql::Integer(start));
    }
    if let Some(end) = input.end {
        parts.push("m.timestamp <= ?".into());
        binds.push(Sql::Integer(end));
    }
    if !tokens.is_empty() {
        let mut or = Vec::new();
        for token in tokens.iter().take(12) {
            or.push("lower(m.content) LIKE ?".to_string());
            binds.push(Sql::Text(format!("%{token}%")));
        }
        if !fts_hits.is_empty() {
            let list: Vec<&String> = fts_hits.iter().take(80).collect();
            or.push(format!("m.id IN ({})", vec!["?"; list.len()].join(",")));
            binds.extend(list.into_iter().map(|id| Sql::Text(id.clone())));
        }
        parts.push(format!("({})", or.join(" OR ")));
    }
    let sql = format!(
        "SELECT m.*, s.title AS session_title FROM messages m LEFT JOIN sessions s ON s.id = m.session_id WHERE {} ORDER BY m.timestamp DESC LIMIT 120",
        parts.join(" AND ")
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<(Value, Option<String>)> = stmt
        .query_map(params_from_iter(binds.iter()), |row| {
            Ok((repo::map_message(row), row.get::<_, Option<String>>("session_title")?.filter(|t| !t.is_empty())))
        })?
        .collect::<Result<_, _>>()?;
    let mut scored: Vec<(i64, i64, Value, Option<String>)> = rows
        .into_iter()
        .map(|(message, title)| {
            let content = message["content"].as_str().unwrap_or_default().to_lowercase();
            let id = message["id"].as_str().unwrap_or_default();
            let mut score = if fts_hits.iter().any(|h| h == id) { 3 } else { 0 };
            for token in &tokens {
                if content.contains(token.as_str()) {
                    score += if token.chars().count() >= 3 { 3 } else { 2 };
                }
            }
            if message["sessionId"] == input.session_id.as_str() {
                score += 2;
            }
            if bounded {
                score += 3;
            }
            (score, message["timestamp"].as_i64().unwrap_or(0), message, title)
        })
        .filter(|(score, ..)| *score > 0 || bounded)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    scored.truncate(limit);
    Ok(scored.into_iter().map(|(_, _, message, title)| (message, title)).collect())
}

struct Lcg(u64);

impl Lcg {
    fn next_usize(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % bound
    }
}

fn setup_db(label: &str) -> (crate::util::TestDir, Connection) {
    let dir = crate::util::test_dir(label);
    let conn = crate::db::open_database(&dir).unwrap().conn;
    for (id, title, ws) in [("s1", "Session One", "/w"), ("s2", "Session Two", "/w"), ("s3", "Other Workspace", "/other")] {
        conn.execute(
            "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES (?, ?, ?, 'claude', 1, 1)",
            params![id, title, ws],
        )
        .unwrap();
    }
    (dir, conn)
}

fn insert_message(conn: &Connection, id: &str, session_id: &str, kind: &str, content: &str, timestamp: i64) {
    conn.execute(
        "INSERT INTO messages (id, session_id, sender_id, type, content, timestamp) VALUES (?, ?, 'user', ?, ?, ?)",
        params![id, session_id, kind, content, timestamp],
    )
    .unwrap();
}

const ALPHABET: &[&str] = &[
    "a", "b", "c", "ab", "abc", "0", "1", "_", ".", "-", " ", "A", "B", "大", "股", "测试", "契约", "，", "\n", "é", "K", "\"", "%", "_x",
];

fn gen_alnum(rng: &mut Lcg, len: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    (0..len).map(|_| CHARS[rng.next_usize(CHARS.len())] as char).collect()
}

fn gen_text(rng: &mut Lcg, max_chars: usize, cap_word_run: bool) -> String {
    let target = rng.next_usize(max_chars + 1);
    let mut out = String::new();
    let mut chars = 0usize;
    let mut run = 0usize;
    while chars < target {
        let piece = ALPHABET[rng.next_usize(ALPHABET.len())];
        let piece_len = piece.chars().count();
        if cap_word_run && run + piece_len > 20 {
            out.push(' ');
            chars += 1;
            run = 0;
            continue;
        }
        out.push_str(piece);
        chars += piece_len;
        if piece.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) {
            run += piece_len;
        } else {
            run = 0;
        }
    }
    out
}

fn make_input(query: &str, cross_session: bool, start: Option<i64>, limit: f64) -> SearchInput {
    SearchInput { session_id: "s1".into(), workspace_path: Some("/w".into()), query: query.into(), start, end: None, cross_session, limit }
}

#[test]
fn short_tokens_give_the_same_results_as_before() {
    let sessions = ["s1", "s2", "s3"];
    let types = ["USER_TEXT", "EXECUTION_FEEDBACK", "PLAN_APPROVAL_CARD", "SUPERVISOR_PLAN"];
    let mut rng = Lcg(0x5eed_f750_0064_0001);
    let mut comparisons = 0usize;
    let mut near_limit_fts_hits = 0usize;

    for round in 0..60usize {
        let (_dir, conn) = setup_db(&format!("kt5-t1-{round}"));
        let len0 = 50 + rng.next_usize(10);
        let len1 = 60 + rng.next_usize(4);
        let embedded = [gen_alnum(&mut rng, len0), gen_alnum(&mut rng, len1), gen_alnum(&mut rng, 64)];

        for idx in 0..40usize {
            let sid = sessions[rng.next_usize(sessions.len())];
            let kind = types[rng.next_usize(types.len())];
            let ts = 1000 + rng.next_usize(12) as i64;
            let mut content = gen_text(&mut rng, 120, false);
            if let Some(tok) = embedded.get(idx) {
                content = format!("{content} {tok} ");
            }
            insert_message(&conn, &format!("m-{round}-{idx}"), sid, kind, &content, ts);
        }

        for q_idx in 0..60usize {
            let mut query = gen_text(&mut rng, 90, true);
            if q_idx < 12 {
                let tok = &embedded[q_idx % embedded.len()];
                query = format!("{query} {tok}");
            } else if q_idx < 18 {
                let extra_len = 60 + rng.next_usize(5);
                let extra = gen_alnum(&mut rng, extra_len);
                query = format!("{query} {extra}");
            }
            let tokens = search_tokens(&query);
            assert!(
                tokens.iter().all(|t| t.chars().count() <= LONG_TOKEN_CHARS),
                "round {round} query {q_idx} produced a token over {LONG_TOKEN_CHARS} chars: {tokens:?}"
            );

            let near_limit_tokens: Vec<String> =
                tokens.iter().filter(|t| (50..=LONG_TOKEN_CHARS).contains(&t.chars().count())).cloned().collect();
            if let Some(expr) = fts_expression(&near_limit_tokens)
                && let Ok(mut stmt) = conn.prepare("SELECT 1 FROM messages_fts WHERE messages_fts MATCH ? LIMIT 1")
                && let Ok(mut rows) = stmt.query([&expr])
                && rows.next().ok().flatten().is_some()
            {
                near_limit_fts_hits += 1;
            }

            let params_list = [(true, None, 6.0), (false, None, 30.0), (true, Some(1006), 10.0)];
            for (cross_session, start, limit) in params_list {
                let got = messages(&conn, make_input(&query, cross_session, start, limit));
                let want = reference_messages(&conn, make_input(&query, cross_session, start, limit));
                match (got, want) {
                    (Ok(a), Ok(b)) => assert_eq!(a, b, "round {round} query {q_idx} params ({cross_session}, {start:?}, {limit})"),
                    (Err(a), Err(b)) => {
                        assert_eq!(
                            format!("{a:?}"),
                            format!("{b:?}"),
                            "round {round} query {q_idx} params ({cross_session}, {start:?}, {limit})"
                        )
                    }
                    (a, b) => panic!("round {round} query {q_idx} Ok/Err mismatch: got {a:?}, want {b:?}"),
                }
                comparisons += 1;
            }
        }
    }

    assert_eq!(comparisons, 60 * 60 * 3);
    assert!(near_limit_fts_hits > 0, "expected near-limit tokens (50..=64 chars) to hit FTS");
    println!("[KT5 T1] comparisons={comparisons} near_limit_fts_hits={near_limit_fts_hits}");
}

#[test]
fn fts_expression_drops_only_tokens_over_the_limit() {
    let tok64 = "x".repeat(64);
    let tok65 = "y".repeat(65);
    assert_eq!(fts_expression(&[tok64.clone(), tok65, "abc".into(), "ab".into()]), Some(format!("\"{tok64}\" OR \"abc\"")));

    assert_eq!(fts_expression(&["z".repeat(65)]), None);

    let mut quota = vec!["l".repeat(65)];
    for i in 1..=10 {
        quota.push(format!("t{i:02}"));
    }
    assert_eq!(
        fts_expression(&quota),
        Some("\"t01\" OR \"t02\" OR \"t03\" OR \"t04\" OR \"t05\" OR \"t06\" OR \"t07\" OR \"t08\" OR \"t09\"".into())
    );

    assert_eq!(fts_expression(&["a\"bc".into()]), Some("\"a\"\"bc\"".into()));
}

#[test]
fn like_pattern_keeps_the_first_64_characters() {
    let s64 = "a".repeat(64);
    assert_eq!(like_pattern(&s64), format!("%{s64}%"));

    let s65 = format!("{}z", "a".repeat(64));
    assert_eq!(like_pattern(&s65), format!("%{}%", "a".repeat(64)));

    let hybrid = format!("大{}", "a".repeat(70));
    assert_eq!(like_pattern(&hybrid), format!("%大{}%", "a".repeat(63)));

    let huge = "ab".repeat(30_000);
    assert_eq!(like_pattern(&huge).chars().count(), 66);

    assert_eq!(like_pattern(""), "%%");
}

#[test]
fn a_token_over_the_like_limit_no_longer_fails() {
    let (_dir, conn) = setup_db("kt5-t4");
    let big = "ab".repeat(26_000);
    insert_message(&conn, "m-big", "s2", "USER_TEXT", &format!("贴 {big}"), 100);

    let query = format!("再看 {big}");
    let ref_err = reference_messages(&conn, make_input(&query, true, None, 10.0)).unwrap_err();
    assert!(format!("{ref_err:?}").contains("LIKE or GLOB pattern too complex"), "unexpected reference error: {ref_err:?}");

    let hits = messages(&conn, make_input(&query, true, None, 10.0)).unwrap();
    assert!(!hits.is_empty());
    assert_eq!(hits[0].0["id"], "m-big");

    let searched = search(&conn, make_input(&query, true, None, 10.0)).unwrap();
    assert!(searched["total"].as_u64().unwrap() >= 1);
}

#[test]
fn long_tokens_change_order_as_documented() {
    let (_dir, conn) = setup_db("kt5-t5");
    let blob = "deadbeef".repeat(10);
    assert_eq!(blob.len(), 80);

    insert_message(&conn, "old-blob", "s2", "USER_TEXT", &format!("payload {blob}"), 100);
    insert_message(&conn, "zzz", "s2", "USER_TEXT", "has zzzq here", 90);
    insert_message(&conn, "prefix-only", "s1", "USER_TEXT", &format!("only {}", &blob[..70]), 95);

    let query = format!("{blob} zzzq");
    let ids = |res: ApiResult<Vec<(Value, Option<String>)>>| -> Vec<String> {
        res.unwrap().into_iter().map(|(m, _)| m["id"].as_str().unwrap().to_string()).collect()
    };

    assert_eq!(ids(messages(&conn, make_input(&query, true, None, 10.0))), vec!["zzz", "old-blob", "prefix-only"]);
    assert_eq!(ids(reference_messages(&conn, make_input(&query, true, None, 10.0))), vec!["old-blob", "zzz"]);

    assert_eq!(ids(messages(&conn, make_input(&query, false, None, 10.0))), vec!["prefix-only"]);
    assert_eq!(ids(reference_messages(&conn, make_input(&query, false, None, 10.0))), Vec::<String>::new());
}
