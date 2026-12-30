//! What a conversation is told when the copy of its folder is not what a planning or a run can take: a removal stopped on
//! its way, or it had something nobody else has.

use serde_json::json;

use super::local_run_tests::Fixture;
use super::plans;
use crate::repo;

async fn events(f: &Fixture) -> Vec<String> {
    let sid = f.session.clone();
    let all = f.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap();
    all.iter().filter(|m| m["type"] == "SYSTEM_EVENT").map(|m| m["content"].as_str().unwrap().to_string()).collect()
}

// N2: planned by the user, planned by the clock and approved: the same true sentence, and it stays in the conversation.
#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_says_that_the_removal_of_its_project_stopped() {
    for half in [false, true] {
        let f = Fixture::new("l13b-stopped").await;
        let copy = f.mirror.parent().unwrap().to_path_buf();
        let id = copy.file_name().unwrap().to_string_lossy().into_owned();
        let going = copy.with_file_name(format!("{id}.deleting"));
        let folder = f.user.to_string_lossy().into_owned();
        f.card("plan_a", json!({})).await;
        std::fs::rename(&copy, &going).unwrap();
        let notes = if half {
            std::fs::remove_dir_all(going.join("mirror/.git")).unwrap();
            json!({"cleared": [{"id": id, "path": "x", "bytes": null, "why": "x", "at": 1, "project": true, "done": false}]})
        } else {
            json!({ "moved": [id] })
        };
        std::fs::write(copy.with_file_name("leftovers.json"), notes.to_string()).unwrap();

        let planned = plans::planning_folder(&f.state, &f.session, &folder).await.err().unwrap();
        assert!(planned.contains(&format!("{id}.deleting")) && planned.contains("查看导入情况"), "{planned}");
        assert_eq!(events(&f).await, [planned.as_str()]);
        // Said once, as long as nothing else was said.
        assert_eq!(plans::planning_folder(&f.state, &f.session, &folder).await.err().unwrap(), planned);
        assert_eq!(f.approve("plan_a").await.unwrap_err(), planned);
        assert_eq!(events(&f).await, [planned.as_str()]);
        let sid = f.session.clone();
        let user =
            move |conn: &rusqlite::Connection| super::store::add_message(conn, &sid, ("user", "用户"), "USER_TEXT", "再试").map(|_| ());
        f.state.db.call(move |conn| user(conn)).await.unwrap();
        assert_eq!(f.approve("plan_a").await.unwrap_err(), planned);
        assert_eq!(events(&f).await, [planned.as_str(), planned.as_str()]);
        assert_eq!(f.plan("plan_a").await["status"], "PENDING");
        assert!(going.exists() && !copy.exists());
        f.end().await;
    }
}

// D1: whoever brings the copy up to date, the conversation says what was put aside, once, and where it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_says_what_was_put_aside() {
    for approving in [false, true] {
        let f = Fixture::new("l13b-aside").await;
        f.card("plan_a", json!({})).await;
        std::fs::write(f.mirror.join("草稿.txt"), "只在这里").unwrap();
        if approving {
            f.approve("plan_a").await.unwrap();
        } else {
            drop(plans::planning_folder(&f.state, &f.session, &f.user.to_string_lossy()).await.unwrap());
        }
        let said: Vec<String> = events(&f).await.into_iter().filter(|said| said.contains("草稿.txt")).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        let place = f.mirror.with_file_name("set-aside");
        assert!(said[0].contains(&*place.to_string_lossy()), "{said:?}");
        let when = std::fs::read_dir(&place).unwrap().next().unwrap().unwrap().path();
        assert_eq!(std::fs::read_to_string(when.join("草稿.txt")).unwrap(), "只在这里");
        assert!(!f.mirror.join("草稿.txt").exists());
        f.end().await;
    }
}
