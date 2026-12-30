//! What of an undo cannot be seen for a while is no answer, every way out that is named leads somewhere, and whose
//! doing it is that a file is left alone is true: whole runs, with the fixtures of `local_lost_tests`.

use super::*;

impl Fixture {
    async fn times_said(&self, what: &str) -> usize {
        let sid = self.session.clone();
        let all = self.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap();
        all.iter().filter(|m| m["content"].as_str().is_some_and(|c| c.contains(what))).count()
    }

    async fn delete_session(&self) -> Result<(), crate::error::ApiError> {
        crate::routes::delete_session(
            axum::extract::State(self.state.clone()),
            axum::extract::Path(self.session.clone()),
            axum::extract::Query(std::collections::HashMap::new()),
        )
        .await
        .map(|_| ())
    }
}

const UNSEEN: &str = "现在看不到那个位置，没法核对撤到了哪一步";

// The disk of the user is not there at the start, and nothing is left of the journal: that says nothing of the undo.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_is_not_forgotten_while_the_folder_is_away() {
    for harm in [Harm::NoFolder, Harm::File, Harm::Half] {
        for start in [false, true] {
            let label = format!("{harm:?} {start}");
            let (f, before, after, id) = two("lm3r3-away", harm).await;
            let aside = f.user.with_extension("unplugged");
            std::fs::rename(&*f.user, &aside).unwrap();
            for _ in 0..2 {
                f.restart().await;
                f.undo().await.expect_err(&label);
                f.undo_of(LATER).await.expect_err(&label);
                f.keep_of(LATER).await.expect_err(&label);
                let undo = f.write_back_of(LATER).await["undo"].clone();
                assert_eq!((&undo["id"], &undo["state"]), (&json!(id), &json!("writing")), "{label}: {undo}");
                let said = undo["message"].as_str().unwrap();
                assert!(said.contains(UNSEEN) && said.contains("接回来") && !said.contains("不在原处："), "{label}: {said}");
            }
            assert_eq!(f.times_said(UNSEEN).await, 1, "{label}");
            std::fs::rename(&aside, &*f.user).unwrap();
            if start {
                f.restart().await;
            }
            assert!(f.new_plan("plan_c").await.unwrap_err().contains(UNKNOWN), "{label}");
            let said = f.undo().await.unwrap_err();
            assert!(said.contains(OTHERS), "{label}: {said}");
            let undo = f.write_back_of(LATER).await["undo"].clone();
            assert!(!undo["message"].as_str().unwrap().contains(UNSEEN), "{label}: {undo}");
            if is_gone(harm) {
                assert!(undo["message"].as_str().unwrap().contains("这些文件现在不在原处：别的.txt。"), "{label}: {undo}");
            }
            f.undo_of(LATER).await.unwrap();
            assert_eq!(folder(&f).0, after, "{label}");
            f.undo().await.unwrap();
            assert_eq!(folder(&f).0, before, "{label}");
            f.finished().await;
        }
    }
}

// Nothing had been begun: that is found out once the folder is there again, and said.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_did_nothing_is_over_once_the_folder_is_back() {
    for start in [false, true] {
        let f = Fixture::new("lm3r3-nothing").await;
        f.delivered(both).await;
        f.click("publish").await.unwrap();
        let after = contents(&f.user);
        let id = f.undo_stops(CrashPoint::AfterJournal).await;
        f.harm(&id, Harm::NoFolder);
        let aside = f.user.with_extension("unplugged");
        std::fs::rename(&*f.user, &aside).unwrap();
        f.restart().await;
        assert!(f.undo_message().await.contains(UNSEEN), "{start}");
        std::fs::rename(&aside, &*f.user).unwrap();
        if start {
            f.restart().await;
        }
        f.new_plan("plan_c").await.unwrap();
        assert_eq!(f.write_back().await["undo"], Value::Null, "{start}");
        assert!(f.said("没有看到上次撤销动过文件").await, "{start}");
        assert_eq!(folder(&f).0, after);
        f.finished().await;
    }
}

// Not only the whole folder: a file, what lies next to it, the folder it is in or the record that cannot be looked at.
#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_read_is_not_taken_for_untouched() {
    for how in ["the file", "the record", "no record"] {
        let f = Fixture::new("lm3r3-unread").await;
        f.delivered(both).await;
        f.click("publish").await.unwrap();
        let id = f.undo_stops(CrashPoint::AfterJournal).await;
        f.harm(&id, Harm::NoFolder);
        let record = f.journal_dir(f.write_back().await["id"].as_str().unwrap());
        let (at, aside) = match how {
            "the file" => (f.user.join("别的.txt"), f.base().join("aside.txt")),
            "the record" => (record.join("journal.json"), f.base().join("aside.json")),
            _ => (record.clone(), f.base().join("aside")),
        };
        std::fs::rename(&at, &aside).unwrap();
        if how != "no record" {
            // Every system refuses to read a folder as a file, and says nothing of what was there.
            std::fs::create_dir(&at).unwrap();
        }
        f.restart().await;
        let undo = f.write_back().await["undo"].clone();
        assert_eq!((&undo["id"], &undo["state"]), (&json!(id), &json!("writing")), "{how}: {undo}");
        assert!(f.new_plan("plan_b").await.unwrap_err().contains(UNKNOWN), "{how}");
        if how != "no record" {
            std::fs::remove_dir(&at).unwrap();
        }
        std::fs::rename(&aside, &at).unwrap();
        f.new_plan("plan_c").await.unwrap_or_else(|why| panic!("{how}: {why}"));
        f.finished().await;
    }
}

// The same of a file that had been moved away: next to its place, or with the folder it is in.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_moved_away_out_of_sight_is_not_forgotten() {
    for folder_away in [false, true] {
        let f = Fixture::new("lm3r3-sub").await;
        f.delivered(|candidate| {
            std::fs::create_dir(candidate.join("子")).unwrap();
            std::fs::write(candidate.join("子/甲.txt"), "第一轮\n").unwrap();
        })
        .await;
        f.click("publish").await.unwrap();
        let first = contents(&f.user);
        f.delivered_as("plan_b", |candidate| std::fs::write(candidate.join("子/甲.txt"), "第二轮\n").unwrap()).await;
        f.click_on(LATER, "publish").await.unwrap();
        f.faults(cut(CrashPoint::AfterMovedAside(0)));
        f.undo_of(LATER).await.unwrap_err();
        f.faults(TestHooks::default());
        let id = f.write_back_of(LATER).await["undo"]["id"].as_str().unwrap().to_string();
        f.harm(&id, Harm::NoFolder);
        let mut hidden = Vec::new();
        if folder_away {
            hidden.push((f.user.join("子"), f.base().join("aside")));
        } else {
            for (k, (rel, _)) in folder(&f).1.into_iter().enumerate() {
                hidden.push((f.user.join(rel), f.base().join(format!("aside-{k}"))));
            }
        }
        for (at, aside) in &hidden {
            std::fs::rename(at, aside).unwrap();
            if !folder_away {
                std::fs::create_dir(at).unwrap();
            }
        }
        f.restart().await;
        let undo = f.write_back_of(LATER).await["undo"].clone();
        assert_eq!((&undo["id"], &undo["state"]), (&json!(id), &json!("writing")), "{folder_away}: {undo}");
        assert!(f.new_plan("plan_c").await.unwrap_err().contains(UNKNOWN), "{folder_away}");
        for (at, aside) in &hidden {
            if !folder_away {
                std::fs::remove_dir(at).unwrap();
            }
            std::fs::rename(aside, at).unwrap();
        }
        f.undo_of(LATER).await.unwrap();
        assert_eq!(folder(&f).0, first, "{folder_away}");
        f.finished().await;
    }
}

// Another folder is where the one of the user was, with the same files as after the write-back: it says nothing of the
// undo, which did its part elsewhere.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_in_place_of_the_folder_says_nothing_of_the_undo() {
    let (f, _, _, id) = two("lm3r3-link", Harm::NoFolder).await;
    let (aside, other) = (f.user.with_extension("unplugged"), crate::util::test_dir("lm3r3-other"));
    std::fs::rename(&*f.user, &aside).unwrap();
    std::fs::write(other.join("别的.txt"), "第二轮\n").unwrap();
    crate::util::dir_link(&f.user, &other);
    f.restart().await;
    let undo = f.write_back_of(LATER).await["undo"].clone();
    assert_eq!((&undo["id"], &undo["state"]), (&json!(id), &json!("writing")), "{undo}");
    assert!(undo["message"].as_str().unwrap().contains(UNSEEN), "{undo}");
    std::fs::remove_dir(&*f.user).or_else(|_| std::fs::remove_file(&*f.user)).unwrap();
    std::fs::rename(&aside, &*f.user).unwrap();
    assert!(f.new_plan("plan_c").await.unwrap_err().contains(UNKNOWN));
    f.finished().await;
}

// A file is there again by the user's hand, and the one that was moved away still lies next to it.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_file_in_its_place_does_not_hide_the_one_moved_away() {
    let (f, _, _, id) = two("lm3r3-anew", Harm::NoFolder).await;
    std::fs::write(f.user.join("别的.txt"), THEIRS).unwrap();
    f.restart().await;
    let undo = f.write_back_of(LATER).await["undo"].clone();
    assert_eq!((&undo["id"], &undo["state"]), (&json!(id), &json!("writing")), "{undo}");
    for (rel, _) in folder(&f).1 {
        assert!(undo["message"].as_str().unwrap().contains(&rel), "{undo}");
    }
    assert!(f.new_plan("plan_c").await.unwrap_err().contains(UNKNOWN));
    f.finished().await;
}

// The conversation has the only way on: it stays until the undo is over, one way or the other, or the project is gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_with_an_open_undo_is_not_deleted() {
    for way in ["undo", "leave", "project"] {
        let (f, _, _, _) = two("lm3r3-session", Harm::Half).await;
        for _ in 0..2 {
            let refused = f.delete_session().await.unwrap_err();
            assert_eq!((refused.status.as_u16(), refused.code), (409, Some("SESSION_UNDO_OPEN")), "{way}");
            let said = refused.message;
            assert!(said.contains("“改说明”（写了 别的.txt）那次写回的撤销还没有做完") && said.contains("再撤销一次"), "{way}: {said}");
            assert!(said.contains("请先删除这个本地文件夹项目"), "{way}: {said}");
            f.restart().await;
        }
        match way {
            "undo" => drop(f.undo_of(LATER).await.unwrap()),
            "leave" => {
                let whole = std::fs::read_dir(f.base().join("history")).unwrap().flatten().map(|entry| entry.path().join("pre"));
                for dir in whole.chain([f.base().join("journal")]).filter(|dir| dir.is_dir()) {
                    damage(&dir);
                }
                for (rel, _) in folder(&f).1 {
                    std::fs::write(f.user.join(rel), "坏了").unwrap();
                }
                f.undo_of(LATER).await.unwrap_err();
                assert_eq!(f.delete_session().await.unwrap_err().code, Some("SESSION_UNDO_OPEN"));
                f.keep_of(LATER).await.unwrap();
            }
            _ => {
                let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
                routes::tests::delete_project(&f.state, &project.id, true).await.unwrap();
            }
        }
        f.delete_session().await.unwrap_or_else(|why| panic!("{way}: {}", why.message));
        f.end().await;
    }
}

/// Every file below `dir` that is no journal has something else in it.
fn damage(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            damage(&path);
        } else if path.file_name().is_some_and(|name| name != "journal.json") {
            std::fs::write(path, "坏了").unwrap();
        }
    }
}

// One that an earlier version did delete: nobody is sent to a result that cannot be opened.
#[tokio::test(flavor = "multi_thread")]
async fn without_its_conversation_the_way_out_of_an_unknown_undo_is_another_one() {
    let (f, _, _, _) = two("lm3r3-gone", Harm::Half).await;
    let sid = f.session.clone();
    assert!(f.state.db.call(move |conn| repo::delete_session(conn, &sid)).await.unwrap());
    let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    let said = work::nothing_unknown(&f.state, &project.root_path.to_string_lossy()).await.unwrap_err();
    assert!(said.contains(UNKNOWN) && said.contains("所在的对话已经删掉了"), "{said}");
    assert!(said.contains("删除这个本地文件夹项目、重新导入") && !said.contains("那次写回的结果里再撤销一次"), "{said}");
    f.end().await;
}

// The user kept the folder without the file that a later undo had moved away, and no copy of it is whole: that it is
// not there is not their doing. What a later write-back wrote is not either, and what they wrote is.
#[tokio::test(flavor = "multi_thread")]
async fn whose_doing_it_is_that_a_file_is_left_alone_is_true() {
    const YOURS: &str = "这些文件你后来又改过，没有动";
    const ANOTHER: &str = "这些文件在这次写回以后又被别的写回写过，没有动：别的.txt。";
    const UNSURE: &str = "没法确认是你改的，还是程序另一次写回或撤销留下的，没有动：别的.txt。";
    for harm in [Harm::Half, Harm::NoFolder, Harm::File] {
        let (f, before, _, _) = two("lm3r3-whose", harm).await;
        for dir in ["history", "journal"].map(|dir| f.base().join(dir)) {
            damage(&dir);
        }
        // What is next to the files is no copy of theirs either.
        for (rel, _) in folder(&f).1 {
            std::fs::write(f.user.join(rel), "坏了").unwrap();
        }
        std::fs::write(f.backup("说明.txt").await, &before.iter().find(|(rel, _)| rel == "说明.txt").unwrap().1).unwrap();
        f.undo_of(LATER).await.unwrap_err();
        f.keep_of(LATER).await.unwrap();
        f.undo().await.unwrap();
        let said = f.undo_message().await;
        assert!(said.contains(UNSURE) && !said.contains("你后来"), "{harm:?}: {said}");
        f.finished().await;
    }
    for (theirs, whose) in [(None, ANOTHER), (Some(THEIRS), YOURS)] {
        let f = Fixture::new("lm3r3-another").await;
        f.delivered(both).await;
        f.click("publish").await.unwrap();
        f.delivered_as("plan_b", |candidate| std::fs::write(candidate.join("别的.txt"), "第二轮\n").unwrap()).await;
        f.click_on(LATER, "publish").await.unwrap();
        if let Some(theirs) = theirs {
            std::fs::write(f.user.join("别的.txt"), theirs).unwrap();
        }
        f.undo().await.unwrap();
        let said = f.undo_message().await;
        assert!(said.contains(whose) && said.contains(YOURS) == theirs.is_some(), "{said}");
        f.finished().await;
    }
}

// An undo that was cut off and is carried on by the next start says the same; the user never sees what that is kept in.
#[tokio::test(flavor = "multi_thread")]
async fn whose_doing_it_is_is_still_known_after_a_cut() {
    let (f, before, _, _) = two("lm3r3-cut", Harm::Half).await;
    for dir in ["history", "journal"].map(|dir| f.base().join(dir)) {
        damage(&dir);
    }
    for (rel, _) in folder(&f).1 {
        std::fs::write(f.user.join(rel), "坏了").unwrap();
    }
    std::fs::write(f.backup("说明.txt").await, &before.iter().find(|(rel, _)| rel == "说明.txt").unwrap().1).unwrap();
    f.undo_of(LATER).await.unwrap_err();
    f.keep_of(LATER).await.unwrap();
    let id = f.undo_stops(CrashPoint::BeforeFinish).await;
    let run = f.run(RUN).await.unwrap();
    assert_eq!(run["writeBack"]["undo"]["unsure"], json!(["别的.txt"]), "{run}");
    let live = delivery::live(&run).await;
    assert!(live["writeBack"]["undo"].is_object() && live["writeBack"]["undo"].get("unsure").is_none(), "{live}");
    // Not to be read at one start, and carried on by the next one.
    f.harm(&id, Harm::Held);
    f.restart().await;
    assert_eq!(f.write_back().await["undo"]["state"], "writing");
    f.heal(&id);
    f.restart().await;
    assert_eq!(f.write_back().await["undo"]["state"], "undone");
    let said = f.undo_message().await;
    assert!(said.contains("没法确认是你改的") && !said.contains("你后来"), "{said}");
    f.finished().await;
}

// Both ends of the same: the undo can be read for now by nobody, or its record is gone. Every file is told with the
// places of both versions, and not only by its name.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_told_of_an_unreadable_undo_has_the_places_of_both_versions() {
    for harm in [Harm::Held, Harm::NoFolder] {
        let bench = Bench::new("lm3r3-places").await;
        let f = &bench.f;
        let id = f.undo_stops(CrashPoint::AfterMovedAside(0)).await;
        f.harm(&id, harm);
        if harm == Harm::Held {
            f.undo().await.unwrap_err();
            assert_eq!(f.write_back().await["undo"]["mayLeave"], true, "there is no way out of it");
        } else {
            f.restart().await;
        }
        let said = f.undo_message().await;
        assert!(said.contains("这些文件现在不在原处：别的.txt。") && said.contains("这些文件现在是成员写的版本：说明.txt。"), "{said}");
        assert!(said.contains(&format!("“别的.txt”的原内容在“{}”，成员版在“", f.backup("别的.txt").await.display())), "{said}");
        bench.f.finished().await;
    }
}

// ---- the four checks that the acceptance of LM3-R2 could take out ----

// Only the undo that nobody can read is looked at when there is no journal: another run that has just been stored as
// being written is not told that this came to nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_look_at_a_lost_undo_leaves_the_other_runs_as_they_are() {
    let (f, _, _, _) = two("lm3r3-others", Harm::NoFolder).await;
    let mut writing = f.write_back().await;
    writing["state"] = json!("writing");
    writing["id"] = json!("wb-not-begun");
    f.store_of(RUN, writing.clone()).await;
    let _ = f.new_plan("plan_c").await.unwrap_err();
    assert_eq!(f.write_back().await, writing);
    f.end().await;
}

// It is said once in the conversation, however often anybody looks.
#[tokio::test(flavor = "multi_thread")]
async fn that_an_undo_cannot_be_read_is_said_once() {
    let (f, _, _) = lost("lm3r3-once", both, CrashPoint::AfterMovedAside(0)).await;
    const SAID: &str = "上次撤销的记录读不出来了，没法确认撤到了哪一步。";
    f.restart().await;
    assert_eq!(f.times_said(SAID).await, 1);
    // What the record says changes with the files, and that is all.
    std::fs::write(f.user.join("说明.txt"), THEIRS).unwrap();
    let aside = folder(&f).1[0].0.clone();
    std::fs::rename(f.user.join(&aside), f.base().join("aside")).unwrap();
    f.restart().await;
    assert!(!f.undo_message().await.contains(&aside));
    assert_eq!(f.times_said(SAID).await, 1);
    f.finished().await;
}

// Of several that nobody can read the last one is named: it has to go first.
#[tokio::test(flavor = "multi_thread")]
async fn the_last_of_the_undos_that_nobody_can_read_is_named() {
    let (f, _, _, _) = two("lm3r3-last", Harm::Half).await;
    let later = f.write_back_of(LATER).await;
    let mut first = f.write_back().await;
    let gone = "un-000000000000000000000000";
    std::fs::create_dir_all(f.base().join("journal").join(gone).join("pre")).unwrap();
    std::fs::write(f.base().join("journal").join(gone).join("journal.json"), "{").unwrap();
    first["undo"] = json!({ "id": gone, "state": "writing" });
    for (of_first, of_later, named) in [(1, 2, "（写了 别的.txt）"), (2, 1, "（写了 别的.txt、说明.txt）")] {
        let at = |mut record: Value, at: i64| {
            record["at"] = json!(at);
            record
        };
        f.store_of(RUN, at(first.clone(), of_first)).await;
        f.store_of(LATER, at(later.clone(), of_later)).await;
        let said = f.new_plan(&format!("plan_{of_first}")).await.unwrap_err();
        assert!(said.contains(named), "{of_first} {of_later}: {said}");
    }
    f.end().await;
}

// A journal that says it is over, still where the open ones are, and lacks a part: what it says does not count.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_record_that_lacks_a_part_is_not_believed() {
    let bench = Bench::new("lm3r3-part").await;
    let Bench { f, before, .. } = &bench;
    let id = f.undo_stops(CrashPoint::AfterOp(0)).await;
    let at = f.journal_dir(&id).join("journal.json");
    let mut journal: Value = serde_json::from_slice(&std::fs::read(&at).unwrap()).unwrap();
    journal["state"] = json!("applied");
    journal["ops"][1].as_object_mut().unwrap().remove("newHash");
    std::fs::write(&at, serde_json::to_vec_pretty(&journal).unwrap()).unwrap();
    f.restart().await;
    let undo = f.write_back().await["undo"].clone();
    assert_eq!((&undo["id"], &undo["state"]), (&json!(id), &json!("writing")), "{undo}");
    assert!(f.new_plan("plan_b").await.unwrap_err().contains(UNKNOWN));
    f.undo().await.unwrap();
    assert_eq!(folder(f).0, *before);
    bench.f.finished().await;
}

// A file where the folder of the undo was, and the record of the write-back damaged: the end of the last way out.
#[tokio::test(flavor = "multi_thread")]
async fn with_a_file_for_the_undo_and_a_damaged_record_the_user_decides() {
    let (f, _, after, _) = two("lm3r3-cell", Harm::File).await;
    let record = f.journal_dir(f.write_back_of(LATER).await["id"].as_str().unwrap()).join("journal.json");
    let whole = std::fs::read(&record).unwrap();
    std::fs::write(&record, &whole[..whole.len() / 2]).unwrap();
    f.restart().await;
    assert!(f.new_plan("plan_c").await.unwrap_err().contains(UNKNOWN));
    f.undo_of(LATER).await.unwrap_err();
    let undo = f.write_back_of(LATER).await["undo"].clone();
    assert_eq!(undo["mayLeave"], true, "{undo}");
    f.keep_of(LATER).await.unwrap();
    f.undo().await.unwrap();
    let said = f.undo_message().await;
    assert!(!said.contains("你后来"), "{said}");
    assert_eq!(folder(&f).0.len(), after.len(), "{said}");
    f.finished().await;
}

// What the system says of a file that an undo cannot read goes along with its number: of the record of the undo, of
// the one of the write-back, and of the user's file.
#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_read_is_told_with_the_number_of_the_error() {
    const CODE: &str = if cfg!(windows) {
        "系统报的是：被占用，错误码 ERROR_SHARING_VIOLATION(32)。"
    } else {
        "系统报的是：没有权限，错误码 EACCES(13)。"
    };
    let f = Fixture::new("lm3r3-code").await;
    f.delivered(both).await;
    f.click("publish").await.unwrap();
    let own = f.journal_dir(f.write_back().await["id"].as_str().unwrap()).join("journal.json");
    let held = crate::util::Unreadable::new(&own);
    let said = f.undo().await.unwrap_err();
    assert!(said.starts_with("撤销要用的记录现在读不出来") && said.contains(CODE), "{said}");
    drop(held);
    let id = f.undo_stops(CrashPoint::AfterMovedAside(0)).await;
    let held = crate::util::Unreadable::new(&f.journal_dir(&id).join("journal.json"));
    let said = f.undo().await.unwrap_err();
    assert!(said.starts_with("上次撤销的记录现在读不出来") && said.contains(CODE), "{said}");
    drop(held);
    // By a start, which is what tells of it first.
    let f2 = Fixture::new("lm3r3-code-start").await;
    f2.delivered(both).await;
    f2.click("publish").await.unwrap();
    let id = f2.undo_stops(CrashPoint::AfterMovedAside(0)).await;
    let held = crate::util::Unreadable::new(&f2.journal_dir(&id).join("journal.json"));
    f2.restart().await;
    let said = f2.undo_message().await;
    assert!(said.contains(CODE), "{said}");
    drop(held);
    // Nothing is left of the journal, and one of the files is in use.
    f2.harm(&id, Harm::NoFolder);
    let held = crate::util::Unreadable::new(&f2.user.join("说明.txt"));
    f2.restart().await;
    let said = f2.undo_message().await;
    assert!(said.contains(&format!("这些文件现在读不了：说明.txt。{CODE}")), "{said}");
    drop(held);
    f.end().await;
    f2.end().await;
}
