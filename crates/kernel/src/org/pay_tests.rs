//! Salary multipliers in an import: listed apart, changed only where accepted (block R2b).

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::model::Draft;
use super::pay::{Row, Subject, USUAL_PCT, rows, settle};
use super::routes::{ENFORCEABLE, bring_in, preview};
use super::store;
use super::transfer::{FORMAT, changes, export};
use crate::orchestrator::exit_confirm::test_state;
use crate::server::Shared;
use crate::world::payroll;

const A: &str = "pos_000000000000000a";
const B: &str = "pos_000000000000000b";
const C: &str = "pos_000000000000000c";

fn position(id: &str, name: &str, pct: i64) -> Value {
    json!({
        "id": id, "name": name, "rank": 5, "badge": "teal", "payMultiplierPct": pct, "sortOrder": 0,
        "grants": {
            "canSupervise": false, "canReview": false, "canWrite": true, "roles": ["implement"], "autoDispatch": true, "advisable": true,
            "mentionable": true, "mcpDispatchable": false, "recoveryPickable": true, "writeScope": [], "timeLimitSecs": null,
            "maxTasksPerRun": null, "maxAttempts": null
        },
        "duties": { "summary": "干活", "items": [], "focusRoles": [], "tags": [] }
    })
}

fn member(id: &str, position: Option<&str>) -> Value {
    json!({ "agentId": id, "positionId": position, "departmentId": null, "reportsTo": null, "personalDuty": "", "limits": {} })
}

fn file(positions: &[(&str, &str, i64)], members: &[(&str, Option<&str>)]) -> Value {
    json!({
        "format": FORMAT, "rules": { "subtreeDispatch": false, "reviewerOutranks": false }, "departments": [],
        "positions": positions.iter().map(|(id, name, pct)| position(id, name, *pct)).collect::<Vec<_>>(),
        "members": members.iter().map(|(id, position)| member(id, *position)).collect::<Vec<_>>()
    })
}

fn draft(file: &Value) -> Draft {
    let mut value = file.clone();
    value.as_object_mut().unwrap().remove("format");
    value["enforced"] = json!(false);
    let mut draft: Draft = serde_json::from_value(value).unwrap();
    draft.check().unwrap_or_else(|p| panic!("{}: {}", p.path, p.message));
    draft
}

fn row(subject: Subject, id: &str) -> Row {
    Row { subject, id: id.into() }
}

fn accept(ids: &[&str]) -> Value {
    json!(
        ids.iter().map(|id| json!({ "subject": if id.starts_with("pos") { "position" } else { "member" }, "id": id })).collect::<Vec<_>>()
    )
}

async fn import(state: &Shared, revision: i64, file: &Value, accepted: Value) -> (StatusCode, Value, Option<Value>) {
    let body = json!({ "revision": revision, "file": file.to_string(), "acceptPay": accepted }).to_string();
    bring_in(state, body.as_bytes(), ENFORCEABLE).await.unwrap()
}

async fn check(state: &Shared, file: &Value) -> Value {
    let (status, answer) = preview(state, json!({ "file": file.to_string() }).to_string().as_bytes()).await.unwrap();
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer
}

/// (what a position pays, who holds which) as stored.
async fn stored(state: &Shared) -> (Vec<(String, i64)>, Vec<(String, Option<String>)>) {
    let org = state.db.call(|conn| Ok(store::load(conn)?)).await.unwrap().draft;
    (
        org.positions.into_iter().map(|p| (p.name, p.pay_multiplier_pct)).collect(),
        org.members.into_iter().map(|m| (m.agent_id, m.position_id)).collect(),
    )
}

/// A fresh database holding `file`, everything in it accepted; revision 2.
async fn office(name: &str, file: &Value) -> (crate::util::TestDir, Shared) {
    let (dir, state) = test_state(name);
    let rows = check(&state, file).await["pay"].as_array().unwrap().clone();
    let all: Vec<Value> = rows.iter().map(|r| json!({ "subject": r["subject"], "id": r["id"] })).collect();
    let (status, answer, _) = import(&state, 1, file, json!(all)).await;
    assert_eq!((status, &answer["revision"]), (StatusCode::OK, &json!(2)), "{answer}");
    (dir, state)
}

fn pays(list: &[(&str, i64)]) -> Vec<(String, i64)> {
    list.iter().map(|(name, pct)| ((*name).into(), *pct)).collect()
}

fn holds(list: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
    list.iter().map(|(id, position)| ((*id).into(), position.map(Into::into))).collect()
}

// The user's rule of 12-24: what is not ticked keeps its multiplier, everything else comes from the file.
#[tokio::test]
async fn only_accepted_rows_change_their_multiplier() {
    let before = file(&[(A, "甲", 100), (B, "乙", 150)], &[("claude", Some(A)), ("codex", Some(A))]);
    let mut next =
        file(&[(A, "甲二", 200), (B, "乙", 150), (C, "丙", 300)], &[("claude", Some(A)), ("codex", Some(B)), ("gemini", Some(B))]);
    next["members"][1]["personalDuty"] = json!("看管接口");
    let (_dir, state) = office("org-pay", &before).await;

    let answer = check(&state, &next).await;
    assert_eq!(
        answer["pay"],
        json!([
            { "subject": "position", "change": "changed", "id": A, "name": "甲二", "before": 100, "after": 200,
              "nowName": "甲", "stay": ["claude"], "leave": ["codex"] },
            { "subject": "position", "change": "added", "id": C, "name": "丙", "before": 100, "after": 300,
              "nowName": null, "stay": [], "leave": [] },
            { "subject": "member", "change": "changed", "id": "codex", "before": 100, "after": 150,
              "from": { "id": A, "name": "甲" }, "to": { "id": B, "name": "乙" }, "wider": false },
            { "subject": "member", "change": "added", "id": "gemini", "before": 100, "after": 150,
              "from": null, "to": { "id": B, "name": "乙" }, "wider": false }
        ])
    );
    // Told there, and so not among the other changes. (claude stays: its position has another name now.)
    let others: Vec<(&Value, Vec<&Value>)> = answer["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                &c["id"],
                c["fields"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|f| &f["field"])
                    .filter(|f| *f == "payMultiplierPct" || *f == "positionId")
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        others,
        [
            (&json!(A), vec![]),
            (&json!(C), vec![]),
            (&json!("claude"), vec![&json!("positionId")]),
            (&json!("codex"), vec![]),
            (&json!("gemini"), vec![])
        ]
    );

    // Nothing ticked.
    let (status, org, event) = import(&state, 2, &next, json!([])).await;
    assert_eq!((status, &org["revision"], event.is_some()), (StatusCode::OK, &json!(3), true));
    assert_eq!(
        stored(&state).await,
        (pays(&[("甲二", 100), ("乙", 150), ("丙", 100)]), holds(&[("claude", Some(A)), ("codex", Some(A)), ("gemini", None)]))
    );
    assert_eq!(org["members"][1]["personalDuty"], "看管接口", "the other fields of the row are the file's");

    // One row, and only that one; then the rest.
    let (status, ..) = import(&state, 3, &next, accept(&["codex"])).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        stored(&state).await,
        (pays(&[("甲二", 100), ("乙", 150), ("丙", 100)]), holds(&[("claude", Some(A)), ("codex", Some(B)), ("gemini", None)]))
    );
    let (status, ..) = import(&state, 4, &next, accept(&[A, C, "gemini"])).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(check(&state, &next).await["pay"], json!([]));
    assert_eq!(check(&state, &next).await["changes"], json!([]));
}

// A request without the list accepts nothing.
#[tokio::test]
async fn a_request_that_accepts_nothing_changes_no_multiplier() {
    let (_dir, state) = office("org-pay-absent", &file(&[(A, "甲", 100)], &[])).await;
    let next = file(&[(A, "甲", 200)], &[]);
    let body = json!({ "revision": 2, "file": next.to_string() }).to_string();
    let (status, org, event) = bring_in(&state, body.as_bytes(), ENFORCEABLE).await.unwrap();
    assert_eq!((status, &org["revision"], event), (StatusCode::OK, &json!(2), None), "nothing changed, nothing is said");
    assert_eq!(stored(&state).await.0, pays(&[("甲", 100)]));
}

// Only rows the kernel itself found may be accepted, each once; a refusal stores nothing.
#[tokio::test]
async fn a_row_nobody_found_is_refused() {
    let before = file(&[(A, "甲", 100), (B, "乙", 100)], &[("claude", Some(A)), ("codex", Some(A))]);
    let next = file(&[(A, "甲", 200), (B, "乙二", 100)], &[("claude", Some(A)), ("codex", Some(B))]);
    let (_dir, state) = office("org-pay-unknown", &before).await;
    let one = |subject: &str, id: &str| json!({ "subject": subject, "id": id });
    for (path, accepted) in [
        ("acceptPay[0]", json!([one("position", B)])),
        ("acceptPay[1]", json!([one("position", A), one("position", C)])),
        ("acceptPay[0]", json!([one("member", "claude")])),
        ("acceptPay[0]", json!([one("member", "codex")])),
        ("acceptPay[0]", json!([one("member", A)])),
        ("acceptPay[1]", json!([one("position", A), one("position", A)])),
        ("acceptPay[0]", json!([one("rules", A)])),
        ("acceptPay[0]", json!([["position", A]])),
        ("acceptPay[0]", json!([{ "subject": "position", "id": A, "after": 300 }])),
        ("", Value::Null),
    ] {
        let (status, answer, event) = import(&state, 2, &next, accepted.clone()).await;
        assert_eq!(
            (status, &answer["code"], &answer["path"], event),
            (StatusCode::BAD_REQUEST, &json!("INVALID_ORG"), &json!(path), None),
            "{accepted}"
        );
    }
    assert_eq!(stored(&state).await, (pays(&[("甲", 100), ("乙", 100)]), holds(&[("claude", Some(A)), ("codex", Some(A))])));
    // Of another revision it is a conflict, whatever it accepts.
    let body = json!({ "revision": 1, "file": next.to_string(), "acceptPay": accept(&[B]) }).to_string();
    let error = bring_in(&state, body.as_bytes(), ENFORCEABLE).await.unwrap_err();
    assert_eq!((error.status, error.code), (StatusCode::CONFLICT, Some("REVISION_CONFLICT")));
}

// Who loses a position the file does not have keeps the multiplier by keeping that position.
#[tokio::test]
async fn a_position_that_goes_stays_for_those_who_do_not_move() {
    let before = file(&[(A, "甲", 100), (B, "乙", 150)], &[("claude", Some(B)), ("codex", Some(B)), ("gemini", Some(A))]);
    let next = file(&[(A, "甲", 100)], &[("claude", Some(A))]);
    let mut bare = next.clone();
    bare.as_object_mut().unwrap().remove("members");
    for (name, file, claude) in [("org-pay-gone", &next, Some(A)), ("org-pay-gone-bare", &bare, None)] {
        let (_dir, state) = office(name, &before).await;
        let listed = check(&state, file).await["pay"].clone();
        let ids: Vec<&Value> = listed.as_array().unwrap().iter().map(|r| &r["id"]).collect();
        assert_eq!(ids, ["claude", "codex"], "gemini loses nothing");
        import(&state, 2, file, accept(&["claude"])).await;
        let mut held = holds(&[("claude", claude), ("codex", Some(B)), ("gemini", Some(A))]);
        if name == "org-pay-gone" {
            held.truncate(2);
        }
        assert_eq!(stored(&state).await, (pays(&[("甲", 100), ("乙", 150)]), held), "{name}");
        // Nobody left on it: now it goes.
        import(&state, 3, file, accept(&["codex"])).await;
        assert_eq!(stored(&state).await.0, pays(&[("甲", 100)]), "{name}");
    }
    // It cannot stay beside another one that has its name now: nothing is stored, and the user is told what to do.
    let (_dir, state) = office("org-pay-name", &before).await;
    let twin = file(&[(A, "乙", 100)], &[("claude", Some(A)), ("codex", Some(A)), ("gemini", Some(A))]);
    let (status, answer, _) = import(&state, 2, &twin, accept(&["claude"])).await;
    assert_eq!((status, &answer["path"]), (StatusCode::BAD_REQUEST, &json!("acceptPay")));
    assert_eq!(stored(&state).await.0, pays(&[("甲", 100), ("乙", 150)]));
    assert_eq!(import(&state, 2, &twin, accept(&["claude", "codex"])).await.0, StatusCode::OK);
    assert_eq!(stored(&state).await.0, pays(&[("乙", 100)]));
}

/// The answer of a refused import: nothing is stored or sent. What it says, fault by fault.
async fn refusal(state: &Shared, file: &Value, ticks: Value) -> Vec<String> {
    let load = || state.db.call(|conn| Ok(store::load(conn)?));
    let before = load().await.unwrap();
    let (status, answer, event) = import(state, 2, file, ticks).await;
    assert_eq!((status, &answer["code"], event), (StatusCode::BAD_REQUEST, &json!("INVALID_ORG"), None), "{answer}");
    assert!(load().await.unwrap() == before);
    let list = answer["problems"].as_array().unwrap();
    assert!(list.iter().all(|p| p["path"].as_str().unwrap().starts_with("acceptPay")), "{answer}");
    list.iter().map(|p| p["message"].as_str().unwrap().to_owned()).collect()
}

// R2b-F: with nothing ticked, positions that have to stay may not fit beside the file's. The user is told whom to
// tick, on which position, and what is in the way, all at once; doing so is enough.
#[tokio::test]
async fn what_does_not_fit_is_told_by_name() {
    let before = file(
        &[(A, "甲", 100), (B, "乙", 150), (C, "丙", 200)],
        &[("claude", Some(B)), ("codex", Some(B)), ("gemini", Some(C)), ("other", Some(A))],
    );
    let (_dir, state) = office("org-pay-told", &before).await;
    // 甲 is called 乙 now and a new one 丙, but the stored one of that name would be the same; so it takes another that is stored too.
    let d = "pos_000000000000000d";
    let twins =
        file(&[(A, "乙", 100), (d, "丁", 100)], &[("claude", Some(A)), ("codex", Some(A)), ("gemini", Some(d)), ("other", Some(A))]);
    assert_eq!(
        refusal(&state, &twins, json!([])).await,
        [
            "成员 claude、codex 的工资系数没勾，要留在现在的职位「乙」上，但文件里另有一个职位也叫「乙」，重名了。勾上 claude、codex 的工资系数，再导入"
        ]
    );
    assert_eq!(
        refusal(&state, &twins, accept(&["claude"])).await,
        ["成员 codex 的工资系数没勾，要留在现在的职位「乙」上，但文件里另有一个职位也叫「乙」，重名了。勾上 codex 的工资系数，再导入"]
    );

    // Whom it is about, by id: the page adds what the user calls them.
    let (_, answer, _) = import(&state, 2, &twins, json!([])).await;
    assert_eq!(answer["problems"][0]["members"], json!([{ "id": "claude", "name": "claude" }, { "id": "codex", "name": "codex" }]));
    // Where the tool has a name, that is in the words.
    let (old, new) = (draft(&before), draft(&twins));
    let found = settle(&old, new, &[], &|id| format!("{id} CLI")).unwrap_err();
    assert!(found[0].message.starts_with("成员 claude CLI、codex CLI 的工资系数没勾"), "{found:?}");
    assert_eq!(found[0].members[1], ("codex".to_owned(), "codex CLI".to_owned()));

    // Both at once: a name twice and too many.
    let ids: Vec<(String, String)> = (0..31).map(|i| (format!("pos_{:016x}", 0x100 + i), format!("新{i}"))).collect();
    let mut full: Vec<(&str, &str, i64)> = ids.iter().map(|(id, name)| (id.as_str(), name.as_str(), 100)).collect();
    full.push((A, "乙", 100));
    let full = file(&full, &[("claude", None), ("codex", None), ("gemini", None), ("other", Some(A))]);
    let said = refusal(&state, &full, json!([])).await;
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].starts_with("成员 claude、codex 的工资系数没勾，要留在现在的职位「乙」上"), "{said:?}");
    assert_eq!(
        said[1],
        "文件里有 32 个职位，没勾工资系数的成员还要留住 2 个：「乙」（claude、codex）、「丙」（gemini）。加起来 34 个，最多 32 个。至少让其中 2 个不用留：把括号里的成员都勾上，再导入"
    );
    assert_eq!(
        refusal(&state, &full, accept(&["claude", "codex"])).await,
        [
            "文件里有 32 个职位，没勾工资系数的成员还要留住 1 个：「丙」（gemini）。加起来 33 个，最多 32 个。至少让其中 1 个不用留：把括号里的成员都勾上，再导入"
        ]
    );

    // As many members as there may be, and two more that stay without a row in the file.
    let many: Vec<String> = (0..499).map(|i| format!("m{i}")).collect();
    let mut many: Vec<(&str, Option<&str>)> = many.iter().map(|id| (id.as_str(), None)).collect();
    many.push(("codex", Some(B)));
    let crowd = file(&[(A, "甲", 100), (B, "乙", 150)], &many);
    assert_eq!(
        refusal(&state, &crowd, json!([])).await,
        [
            "文件里有 500 位成员，另有 2 位文件里没有、工资系数又没勾，要留在现在的职位上：claude、gemini。加起来 502 位，最多 500 位。至少勾上其中 2 位，再导入"
        ]
    );

    // Rows that are not there to be ticked: each by its place and name.
    let odd = json!([
        { "subject": "position", "id": C }, { "subject": "member", "id": "codex" }, { "subject": "member", "id": "other" },
        { "subject": "member", "id": "codex" }, { "subject": "position", "id": "nowhere" }
    ]);
    assert_eq!(
        refusal(&state, &twins, odd).await,
        [
            "勾选的第 1 行，职位「丙」：工资系数没有要改的",
            "勾选的第 3 行，成员 other：工资系数没有要改的",
            "勾选的第 4 行，成员 codex：工资系数写了两遍",
            "勾选的第 5 行不是组织架构或文件里的职位或成员",
        ]
    );

    // What it said to do is enough.
    let (status, answer, _) = import(&state, 2, &twins, accept(&["claude", "codex"])).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

// R2b-F: the file differs, but only in multipliers nobody ticked and in what stays for them: nothing is
// stored, no time or revision moves, nothing is sent.
#[tokio::test]
async fn an_import_that_comes_to_nothing_stores_and_sends_nothing() {
    let before = file(&[(A, "甲", 100), (B, "乙", 150)], &[("claude", Some(B)), ("codex", Some(A))]);
    let (_dir, state) = office("org-pay-nothing", &before).await;
    let load = || state.db.call(|conn| Ok((store::load(conn)?, conn.query_row("SELECT total_changes()", [], |r| r.get::<_, i64>(0))?)));
    let was = load().await.unwrap();
    let next = file(&[(A, "甲", 200)], &[("codex", Some(A))]);
    let answer = check(&state, &next).await;
    assert_eq!(answer["changes"][0]["change"], "removed", "the preview has something to confirm: {answer}");
    let (status, org, event) = import(&state, 2, &next, json!([])).await;
    assert_eq!((status, &org["revision"], event), (StatusCode::OK, &answer["revision"], None));
    assert!(load().await.unwrap() == was, "not one row was written");
    // A single tick, and it is a change like any other.
    let (_, org, event) = import(&state, 2, &next, accept(&[A])).await;
    assert_eq!((&org["revision"], event.is_some()), (&json!(3), true));
}

// A position that is gone and back under another id, by its name, is the same one: it keeps its multiplier
// unless its row is ticked, and who held it is not somebody who moves.
#[tokio::test]
async fn a_position_made_anew_under_its_name_keeps_its_multiplier() {
    let before = file(&[(A, "甲", 100), (B, "caf\u{e9}", 150)], &[("claude", Some(B)), ("codex", Some(B)), ("gemini", Some(A))]);
    let next = file(&[(A, "甲", 100), (C, " cafe\u{301} ", 100)], &[("claude", Some(C)), ("codex", Some(A)), ("gemini", Some(A))]);
    for (ticks, left, codex) in [(&[] as &[&str], 150, C), (&[C], 100, C), (&["codex"], 150, A), (&[C, "codex"], 100, A)] {
        let (_dir, state) = office("org-pay-anew", &before).await;
        let listed = check(&state, &next).await["pay"].clone();
        assert_eq!(
            listed.as_array().unwrap().iter().map(|r| json!([r["id"], r["change"], r["before"], r["after"]])).collect::<Vec<_>>(),
            [json!([C, "changed", 150, 100]), json!(["codex", "changed", 150, 100])],
        );
        let (status, answer, _) = import(&state, 2, &next, accept(ticks)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let held = holds(&[("claude", Some(C)), ("codex", Some(codex)), ("gemini", Some(A))]);
        assert_eq!(stored(&state).await, (pays(&[("甲", 100), ("caf\u{e9}", left)]), held), "{ticks:?}");
    }
}

// A move counts with what the new position really pays afterwards, which hangs on that one's own row.
#[test]
fn a_move_to_a_position_that_keeps_its_multiplier() {
    let old = draft(&file(&[(A, "甲", 100), (B, "乙", 200)], &[("claude", Some(A))]));
    let next = draft(&file(&[(A, "甲", 100), (B, "乙", 100)], &[("claude", Some(B))]));
    // In the file everybody earns 100: but the position would still pay 200.
    assert_eq!(
        rows(&old, &next).iter().map(|c| c.row.clone()).collect::<Vec<_>>(),
        [row(Subject::Position, B), row(Subject::Member, "claude")]
    );
    let result = |accepted: &[Row]| {
        let org = settle(&old, next.clone(), accepted, &str::to_owned).unwrap_or_else(|p| panic!("{p:?}"));
        (org.members[0].position_id.clone().unwrap(), org.positions[1].pay_multiplier_pct)
    };
    assert_eq!(result(&[]), (A.into(), 200));
    assert_eq!(result(&[row(Subject::Position, B)]), (B.into(), 100));
    assert_eq!(result(&[row(Subject::Member, "claude")]), (B.into(), 200));
}

/// A small deterministic generator, so that a failure can be run again.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n as u64).unwrap()
    }

    fn org(&mut self) -> Draft {
        let mut ids: Vec<usize> = (0..6).filter(|_| self.below(3) > 0).collect();
        if ids.is_empty() {
            ids.push(0);
        }
        // Now and then one that was deleted and made anew: another id, the same name (the last digits).
        let ids: Vec<String> = ids.into_iter().map(|i| format!("pos_{:014x}{i:02x}", usize::from(self.below(4) == 0))).collect();
        let positions: Vec<(&str, &str, i64)> = ids.iter().map(|id| (id.as_str(), &id[18..], [50, 100, 100, 200][self.below(4)])).collect();
        let names: Vec<String> = (0..8).filter(|_| self.below(4) > 0).map(|i| format!("m{i}")).collect();
        let members: Vec<(&str, Option<&str>)> =
            names.iter().map(|m| (m.as_str(), (self.below(4) > 0).then(|| ids[self.below(ids.len())].as_str()))).collect();
        draft(&file(&positions, &members))
    }
}

/// The stored position that `id` of the file is: by id, else by name when its own id is gone.
fn same(old: &Draft, file: &Draft, id: &str) -> String {
    let name = |org: &Draft| org.positions.iter().find(|p| p.id == id).map(|p| p.name.clone());
    let gone = |p: &&super::model::Position| Some(&p.name) == name(file).as_ref() && file.positions.iter().all(|n| n.id != p.id);
    if name(old).is_some() { id.to_owned() } else { old.positions.iter().find(gone).map_or(id.to_owned(), |p| p.id.clone()) }
}

// Whatever is stored, in the file and ticked: no multiplier changes that was not accepted.
#[test]
fn no_multiplier_changes_unless_it_was_accepted() {
    let mut random = Random(0x5eed_1224);
    let pct = |org: &Draft, id: Option<&str>| {
        org.positions.iter().find(|p| Some(p.id.as_str()) == id).map_or(USUAL_PCT, |p| p.pay_multiplier_pct)
    };
    let held = |org: &Draft, id: &str| org.members.iter().find(|m| m.agent_id == id).and_then(|m| m.position_id.clone());
    let (mut kept, mut anew) = (0, 0);
    for round in 0..2000 {
        let (old, file) = (random.org(), random.org());
        let all: Vec<Row> = rows(&old, &file).into_iter().map(|c| c.row).collect();
        assert!(settle(&old, file.clone(), &all, &str::to_owned).unwrap() == file, "round {round}: all accepted is the file");
        let accepted: Vec<Row> = all.iter().filter(|_| random.below(2) == 1).cloned().collect();
        let next = settle(&old, file.clone(), &accepted, &str::to_owned).unwrap();
        for p in &next.positions {
            let was = same(&old, &next, &p.id);
            anew += usize::from(was != p.id);
            let wanted = if accepted.contains(&row(Subject::Position, &p.id)) { pct(&file, Some(&p.id)) } else { pct(&old, Some(&was)) };
            assert_eq!(p.pay_multiplier_pct, wanted, "round {round}: {}", p.id);
        }
        for i in 0..8 {
            let id = format!("m{i}");
            let (was, is) = (held(&old, &id), held(&next, &id));
            if accepted.contains(&row(Subject::Member, &id)) {
                assert_eq!(is, held(&file, &id), "round {round}: {id}");
            } else if was != is && is.as_deref().map(|id| same(&old, &next, id)) != was {
                assert_eq!(pct(&old, was.as_deref()), pct(&next, is.as_deref()), "round {round}: {id}");
            } else if was != held(&file, &id) {
                kept += 1;
            }
        }
        // Nothing but multipliers and positions held for them differs from the file.
        let fields: Vec<Value> = changes(&file, &next)
            .into_iter()
            .filter(|c| c["change"] == "changed")
            .flat_map(|c| c["fields"].as_array().unwrap().clone())
            .collect();
        assert!(fields.iter().all(|f| f["field"] == "payMultiplierPct" || f["field"] == "positionId"), "round {round}: {fields:?}");
    }
    assert!(kept > 100 && anew > 100, "{kept} {anew}");
}

/// What is stored and what is in the file, for each of the cases below.
fn page_pairs() -> Vec<(Draft, Draft)> {
    const CASES: usize = 40;
    let mut random = Random(0x5eed_1225);
    let mut pairs = Vec::new();
    while pairs.len() < CASES {
        let (old, file) = (random.org(), random.org());
        let found = rows(&old, &file);
        if (2..=5).contains(&found.len()) && found.iter().any(|c| c.row.subject == Subject::Position) {
            pairs.push((old, file));
        }
    }
    pairs
}

/// What the page has to say of an import, worked out from what the kernel stores: for `CASES` pairs of
/// organizations and every set of ticks, how many positions and which members earn another multiplier
/// afterwards, and which rows of members (by place in `pay`) hold the position of the file.
/// `old` and `file` are what the page works the same out from for a template (`payRows`, `settlePay`).
fn page_cases() -> String {
    let pct = |org: &Draft, id: Option<&str>| {
        org.positions.iter().find(|p| Some(p.id.as_str()) == id).map_or(USUAL_PCT, |p| p.pay_multiplier_pct)
    };
    let held = |org: &Draft, id: &str| org.members.iter().find(|m| m.agent_id == id).and_then(|m| m.position_id.clone());
    let mut cases = Vec::new();
    for (old, file) in page_pairs() {
        let found = rows(&old, &file);
        let results: Vec<Value> = (0..1_u32 << found.len())
            .map(|ticks| {
                let accepted: Vec<usize> = (0..found.len()).filter(|i| ticks >> i & 1 == 1).collect();
                let list: Vec<Row> = accepted.iter().map(|i| found[*i].row.clone()).collect();
                let next = settle(&old, file.clone(), &list, &str::to_owned).unwrap();
                let members: Vec<String> = (0..8)
                    .map(|i| format!("m{i}"))
                    .filter(|id| pct(&old, held(&old, id).as_deref()) != pct(&next, held(&next, id).as_deref()))
                    .collect();
                let moved: Vec<usize> = (0..found.len())
                    .filter(|i| {
                        found[*i].row.subject == Subject::Member && held(&next, &found[*i].row.id) == held(&file, &found[*i].row.id)
                    })
                    .collect();
                json!({
                    "accept": accepted, "members": members, "moved": moved,
                    "positions": next.positions.iter().filter(|p| p.pay_multiplier_pct != pct(&old, Some(&same(&old, &file, &p.id)))).count()
                })
            })
            .collect();
        let short = |org: &Draft| {
            json!({
                "positions": org.positions.iter().map(|p| json!([p.id, p.name, p.pay_multiplier_pct])).collect::<Vec<_>>(),
                "members": org.members.iter().map(|m| json!([m.agent_id, m.position_id])).collect::<Vec<_>>()
            })
        };
        let pay: Vec<&Value> = found.iter().map(|c| &c.json).collect();
        cases.push(json!({ "old": short(&old), "file": short(&file), "pay": pay, "results": results }).to_string());
    }
    format!("[\n{}\n]\n", cases.join(",\n"))
}

// packages/ui/test/org-import-pay.test.ts holds the sentence above 「确认导入」 against this file, org-preset-pay.test.ts a template.
#[test]
fn the_page_is_tested_against_what_the_kernel_stores() {
    let cases = page_cases();
    if cases != include_str!("../../../../packages/ui/test/fixtures/org-pay-cases.json") {
        let path = std::env::temp_dir().join("org-pay-cases.json");
        std::fs::write(&path, cases).unwrap();
        panic!("packages/ui/test/fixtures/org-pay-cases.json is not what the kernel does now; that is in {}", path.display());
    }
}

/// Merges a run in which each of `members` delivered one small task, and says at how many percent the
/// ledger booked each of these salaries.
async fn payday(state: &Shared, run: &str, members: &[&str]) -> Vec<(String, i64)> {
    let (run, members): (String, Vec<String>) = (run.into(), members.iter().map(|m| (*m).into()).collect());
    state
        .db
        .call(move |conn| {
            let tasks = members.iter().map(|m| payroll::task(m, payroll::LOW)).collect();
            let attempts = members.iter().map(|m| payroll::attempt(m, 0, m, "passed")).collect();
            payroll::save(conn, &run, &payroll::merged(&payroll::session(conn), tasks, attempts));
            let mut stmt = conn
                .prepare("SELECT agent_id, pay_multiplier_pct, gross FROM world_ledger WHERE kind = 'salary' AND run_id = ? ORDER BY id")?;
            let paid = stmt.query_map([&run], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)?)))?.collect::<Result<Vec<_>, _>>()?;
            assert!(paid.iter().all(|(_, pct, gross)| pct == gross), "100 coins at 100%: {paid:?}");
            Ok(paid.into_iter().map(|(agent, pct, _)| (agent, pct)).collect())
        })
        .await
        .unwrap()
}

// R2b with R10b, from the import to the coins: a ticked row is paid from the next salary on, the rest as before.
#[tokio::test]
async fn the_next_salary_follows_the_rows_that_were_accepted() {
    let before = file(&[(A, "甲", 100), (B, "乙", 150)], &[("claude", Some(A)), ("codex", Some(A)), ("gemini", Some(B))]);
    let next = file(&[(A, "甲", 200), (B, "乙", 50)], &[("claude", Some(A)), ("codex", Some(B)), ("gemini", Some(B))]);
    let team = ["claude", "codex", "gemini", "nobody"];
    for (n, (ticks, claude, codex, gemini)) in [
        (&[] as &[&str], 100, 100, 150),
        // codex, not ticked, stays on that position and goes along.
        (&[A], 200, 200, 150),
        (&["codex"], 100, 150, 150),
        (&[A, "codex"], 200, 150, 150),
        (&[B], 100, 100, 50),
        (&[A, B, "codex"], 200, 50, 50),
    ]
    .into_iter()
    .enumerate()
    {
        let (_dir, state) = office(&format!("org-pay-day-{n}"), &before).await;
        let was = pays(&[("claude", 100), ("codex", 100), ("gemini", 150), ("nobody", 100)]);
        assert_eq!(payday(&state, "run_before", &team).await, was);
        let (status, answer, _) = import(&state, 2, &next, accept(ticks)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let is = pays(&[("claude", claude), ("codex", codex), ("gemini", gemini), ("nobody", 100)]);
        assert_eq!(payday(&state, "run_after", &team).await, is, "{ticks:?}");
        // What was paid stays paid, also when its run is saved again.
        assert_eq!(payday(&state, "run_before", &team).await, was, "{ticks:?}");
    }
}

// The sentence above 「确认导入」 (「X 个职位、Y 位成员的工资系数会变，其余不变」) is held against org-pay-cases.json by
// packages/ui/test/org-import-pay.test.ts. Here the same file is held against the salaries: whoever it
// names is paid at another multiplier after the import, nobody else is.
#[tokio::test]
async fn who_the_page_says_changes_is_who_the_next_salary_changes() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../../packages/ui/test/fixtures/org-pay-cases.json")).unwrap();
    let pairs = page_pairs();
    assert_eq!(cases.len(), pairs.len());
    let team = ["m0", "m1", "m2", "m3", "m4", "m5", "m6", "m7"];
    let (_dir, state) = test_state("org-pay-said");
    let mut changed = 0;
    for (n, (case, (old, file))) in cases.iter().zip(pairs).enumerate() {
        let results = case["results"].as_array().unwrap();
        // Nothing ticked, everything ticked, and one set between them, another one in each case.
        for pick in [0, 1 + n % (results.len() - 2), results.len() - 1] {
            let start = old.clone();
            let revision = state
                .db
                .call(move |conn| {
                    let revision = store::load(conn)?.revision;
                    Ok(store::replace(conn, revision, start, |_, _| Ok(())).unwrap_or_else(|_| panic!("stored")).0.revision)
                })
                .await
                .unwrap();
            let was = payday(&state, &format!("run_{n}_{pick}_before"), &team).await;
            let result = &results[pick];
            let ticks: Vec<Value> = result["accept"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| &case["pay"][usize::try_from(i.as_u64().unwrap()).unwrap()])
                .map(|row| json!({ "subject": row["subject"], "id": row["id"] }))
                .collect();
            let (status, answer, _) = import(&state, revision, &export(&file, true), json!(ticks)).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            let is = payday(&state, &format!("run_{n}_{pick}_after"), &team).await;
            assert_eq!((was.len(), is.len()), (team.len(), team.len()));
            let other: Vec<&String> = was.iter().zip(&is).filter(|(was, is)| was != is).map(|(was, _)| &was.0).collect();
            assert_eq!(json!(other), result["members"], "case {n}, ticks {pick}");
            changed += other.len();
        }
    }
    assert!(changed > 50, "{changed}");
}

// The third acceptance, must 3: a position that only gets another name and multiplier allows nobody more.
#[tokio::test]
async fn a_name_and_a_multiplier_allow_nobody_more() {
    let (_dir, state) = office("org-pay-named", &file(&[(A, "员工", 100)], &[("claude", Some(A)), ("codex", Some(A))])).await;
    let mut next = file(&[(A, "顾问", 300)], &[("claude", Some(A)), ("codex", Some(A))]);
    let marks = |answer: &Value| -> Vec<(String, bool)> {
        let changes = answer["changes"].as_array().unwrap().iter().filter(|c| c["subject"] == "member");
        changes.map(|c| (c["fields"][0]["field"].as_str().unwrap().into(), c["fields"][0]["wider"] == true)).collect()
    };
    let answer = check(&state, &next).await;
    assert_eq!(marks(&answer), [("positionId".into(), false), ("positionId".into(), false)]);
    assert_eq!((&answer["pay"][0]["nowName"], &answer["pay"][0]["stay"]), (&json!("员工"), &json!(["claude", "codex"])));
    next["positions"][0]["grants"]["canReview"] = json!(true);
    assert_eq!(marks(&check(&state, &next).await), [("positionId".into(), true), ("positionId".into(), true)]);
}

// A member that stays only for its multiplier keeps its position and nothing else of its own: the file
// has no row for it. The preview lists what goes, its limits among it.
#[tokio::test]
async fn who_stays_for_the_multiplier_keeps_no_limits() {
    let mut before = file(&[(A, "甲", 100), (B, "乙", 150)], &[("claude", Some(B)), ("codex", Some(A))]);
    before["members"][0]["limits"] = json!({ "writeScope": ["src/"], "maxTasksPerRun": 1 });
    before["members"][0]["personalDuty"] = json!("看管接口");
    before["members"][0]["reportsTo"] = json!("codex");
    let (_dir, state) = office("org-pay-limits", &before).await;
    let next = file(&[(A, "甲", 100)], &[("codex", Some(A))]);
    let answer = check(&state, &next).await;
    let gone = answer["changes"].as_array().unwrap().iter().find(|c| c["id"] == "claude").unwrap();
    let limits: Vec<(&Value, &Value, &Value)> = gone["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["field"].as_str().unwrap().starts_with("limits."))
        .map(|f| (&f["field"], &f["before"], &f["after"]))
        .collect();
    assert_eq!(
        limits,
        [(&json!("limits.writeScope"), &json!(["src/"]), &Value::Null), (&json!("limits.maxTasksPerRun"), &json!(1), &Value::Null)]
    );
    let (status, ..) = import(&state, 2, &next, json!([])).await;
    assert_eq!(status, StatusCode::OK);
    let org = state.db.call(|conn| Ok(store::load(conn)?)).await.unwrap().draft;
    assert_eq!(export(&org, true)["members"], json!([member("claude", Some(B)), member("codex", Some(A))]));
}

// Moving up is told beside the money: the position is not among the other changes any more.
#[tokio::test]
async fn a_better_paid_position_that_allows_more_is_marked() {
    let (_dir, state) = office("org-pay-wider", &file(&[(A, "甲", 100), (B, "乙", 150)], &[("claude", Some(A))])).await;
    let mut next = file(&[(A, "甲", 100), (B, "乙", 150)], &[("claude", Some(B))]);
    assert_eq!(check(&state, &next).await["pay"][0]["wider"], json!(false));
    next["positions"][1]["grants"]["canReview"] = json!(true);
    let answer = check(&state, &next).await;
    assert_eq!((&answer["pay"][0]["id"], &answer["pay"][0]["wider"]), (&json!("claude"), &json!(true)));
    let org = state.db.call(|conn| Ok(store::load(conn)?)).await.unwrap().draft;
    assert!(export(&org, true).to_string().contains(r#""payMultiplierPct":150"#));
}
