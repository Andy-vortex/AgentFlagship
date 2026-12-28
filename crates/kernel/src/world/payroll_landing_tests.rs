//! What a merge the kernel was not told the end of, or that was put back since, is paid (GT1-R): once, as soon as
//! the run is recorded as merged, and never taken back. The runs are those of `orchestrator::git_landing_tests`;
//! the tests are here because nothing in `orchestrator/` may use the world but its prompts and `runs.rs`.

use serde_json::json;

use super::{MoneyState, pay_merged};
use crate::orchestrator::git_landing_tests::{BACK, check_target, commit, delivered, merged_then_silent, reason};
use crate::orchestrator::local_publish_tests::RUN;
use crate::orchestrator::local_run_tests::{Fixture, git};
use crate::orchestrator::{delivery, runs};

/// What the ledger has for the run, once a start-up check has found it sound.
async fn paid(f: &Fixture) -> i64 {
    f.state
        .db
        .call(|conn| {
            let run = runs::get_run(conn, RUN)?.unwrap();
            if delivery::project(&run)["reason"] == "MERGED" {
                pay_merged(conn, RUN, &run, MoneyState::Sound);
            }
            Ok(conn.query_row("SELECT count(*) FROM world_ledger WHERE run_id = ?1", [RUN], |r| r.get(0))?)
        })
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_nobody_can_confirm_is_settled_by_the_check_or_the_next_start() {
    for restart in [false, true] {
        let (f, dir, sha) = delivered(&format!("click-unknown-{restart}")).await;
        let silence = merged_then_silent(&dir, &sha, &["for-each-ref"]);
        let said = f.click("publish").await.unwrap_err().message;
        drop(silence);
        assert!(said.contains("没能确认有没有合入") && !said.contains("没有合入。"), "{said}");
        // Not lost by a commit on top either: the board still offers the check, the list says where it is.
        commit(&dir, "version.txt", "1\n").await;
        let live = delivery::live(&f.run(RUN).await.unwrap()).await;
        assert_eq!((&live["reason"], &live["canCheck"]), (&json!("AWAITING_MERGE"), &json!(true)), "{live}");
        let told = reason(&f.preview().await);
        assert!(told.contains("原目标已包含验收结果") && told.contains("只核对目标"), "{told}");
        if restart {
            // Settled at a start only when the user let the program merge by itself.
            let mut run = f.run(RUN).await.unwrap();
            run["allowAutoPublish"] = json!(true);
            f.state.db.call(move |conn| runs::save_run(conn, RUN, &run)).await.unwrap();
            f.restart().await;
        } else {
            check_target(&f).await.unwrap();
        }
        let run = f.run(RUN).await.unwrap();
        assert_eq!((&run["phase"], run.get("mergeLeft"), paid(&f).await), (&json!("PUBLISHED"), None, 1), "restart: {restart}: {run}");
        let told = run["summary"].as_str().unwrap();
        assert!(told.contains("又有了新的提交") && !told.contains("完全一致"), "{told}");
        f.finished().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_result_that_was_put_back_is_recorded_as_merged_and_says_so() {
    let (f, dir, sha) = delivered("click-undone").await;
    git(&dir, &["merge", "-q", "--ff-only", &sha]).await;
    git(&dir, &["revert", "--no-edit", &sha]).await;
    let live = delivery::live(&f.run(RUN).await.unwrap()).await;
    assert_eq!(live["reason"], "AWAITING_MERGE", "{live}");
    let told = reason(&f.preview().await);
    assert!(told.contains("原目标已包含验收结果") && told.contains("只核对目标"), "{told}");
    check_target(&f).await.unwrap();
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], paid(&f).await), (&json!("PUBLISHED"), 1));
    assert!(run["summary"].as_str().unwrap().contains(BACK), "{run}");
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_result_taken_back_after_it_was_recorded_stays_recorded() {
    let (f, dir, sha) = delivered("undone-later").await;
    f.click("publish").await.unwrap();
    let (before, entries) = (f.run(RUN).await.unwrap(), paid(&f).await);
    assert_eq!(before["phase"], "PUBLISHED");
    git(&dir, &["revert", "--no-edit", &sha]).await;
    f.restart().await;
    assert_eq!((f.run(RUN).await.unwrap(), paid(&f).await), (before, entries));
    assert_eq!(delivery::live(&f.run(RUN).await.unwrap()).await["reason"], "MERGED");
    f.finished().await;
}
