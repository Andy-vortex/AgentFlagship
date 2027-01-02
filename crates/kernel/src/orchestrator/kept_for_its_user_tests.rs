//! What was paid for and passed stays where its user can find it, also when the record of the run is no help: it cannot
//! be read at that moment, or it names another supervisor than the one who reviewed (a run begun by an earlier version
//! with the plan of the supervisor before, SUPSWAP).

use super::super::super::super::wrap_up;
use super::*;

/// Its record cannot be read when it is about to be put away: the result that was paid for stays, and is offered.
#[tokio::test(flavor = "multi_thread")]
async fn a_passed_result_whose_record_cannot_be_read_is_not_put_away() {
    for local in [true, false] {
        let g = gate(local).await;
        g.stopped_by(Why::Checks, At::Lock).await;
        let state = g.state.clone();
        let pause = Arc::new(wrap_up::Pause { at: wrap_up::At::PutAway, reached: Default::default(), go: Default::default() });
        *state.orchestrator.registry().wrap_ups.pause.lock().unwrap() = Some(pause.clone());
        let unread = async {
            tokio::time::timeout(std::time::Duration::from_secs(60), pause.reached.notified()).await.expect("did not end");
            change_in(&state, Box::new(|conn| conn.execute_batch("ALTER TABLE app_settings RENAME TO gone").unwrap())).await;
            pause.go.notify_one();
        };
        let (over, ()) = tokio::join!(g.ends(), unread);
        over.change(Box::new(|conn| conn.execute_batch("ALTER TABLE gone RENAME TO app_settings").unwrap())).await;
        let record = over.record().await;
        assert!(Path::new(record["candidatePath"].as_str().unwrap()).is_dir(), "{local}: {record}");
        assert!(over.card().await.is_some(), "{local}");
        over.close().await;
    }
}

/// As an earlier version stored it: for who planned, while the run itself had who led by then.
fn recorded_for_another(conn: &mut rusqlite::Connection) {
    let stored = conn.execute(
        "UPDATE app_settings SET value_json = json_set(value_json, '$.supervisorId', 'gemini') WHERE key LIKE ?1",
        [format!("%{RUN}%")],
    );
    assert_eq!(stored.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passed_result_recorded_for_another_supervisor_is_kept_and_shown() {
    for local in [true, false] {
        let g = gate(local).await;
        g.change(Box::new(recorded_for_another)).await;
        let over = g.ends().await;
        let record = over.record().await;
        assert_eq!((&record["phase"], &record["review"]["passed"]), (&json!("BLOCKED"), &json!(true)), "{local}: {record}");
        assert_ne!(record["supervisorId"], record["quality"]["reviewer"], "{local}: not the case this is about");
        let before = over.project().await;
        assert_eq!(before.1, over.base, "{local}: merged");
        let folder = PathBuf::from(record["candidatePath"].as_str().unwrap());
        assert_eq!(std::fs::read(folder.join("new.txt")).unwrap(), b"delivered\n", "{local}: the candidate is gone");
        let summary = record["summary"].as_str().unwrap();
        assert!(summary.contains("复核通过了") && summary.contains("没有合入") && !summary.contains("流程中断"), "{local}: {summary}");
        assert!(!recovery::undecided(&record), "{local}: it keeps the next run away for nothing");

        for again in [false, true] {
            if again {
                over.restart().await;
            }
            let card = over.card().await.unwrap_or_else(|| panic!("{local}: not in the list (restart: {again})"));
            let reason = card["reason"].as_str().unwrap();
            assert_eq!(card["actions"], json!(["end"]), "{local}: {card}");
            assert!(reason.contains(record["candidatePath"].as_str().unwrap()) && reason.contains(BTN_END), "{local}: {reason}");
        }
        // One whose folder an earlier version has put away already: its branch is named.
        std::fs::rename(&folder, folder.with_extension("aside")).unwrap();
        let reason = over.card().await.expect("gone with its folder")["reason"].as_str().unwrap().to_string();
        assert!(reason.contains("工作目录已经不在了") && reason.contains(record["candidateBranch"].as_str().unwrap()), "{reason}");
        std::fs::rename(folder.with_extension("aside"), &folder).unwrap();

        over.click("end", "end").await.unwrap_or_else(|e| panic!("{local}: {e}"));
        assert!(over.card().await.is_none() && folder.join("new.txt").is_file(), "{local}");
        assert_eq!(over.project().await, before, "{local}: something was touched");
        over.close().await;
    }
}
