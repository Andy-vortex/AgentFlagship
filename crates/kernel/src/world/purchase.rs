//! `POST /api/world/purchases`: one IMMEDIATE transaction checks the request, the idempotency key,
//! the item, the payer, the prerequisites, what is already owned and the balance, then writes the
//! ledger entry and the owned item together — both or neither.
//!
//! Order of the checks (each refusal changes nothing):
//! 1. the request's shape — 400 `INVALID_PURCHASE`;
//! 2. the idempotency key `purchase:<requestId>`: when it exists, the same request (normalized
//!    JSON) answers the stored first response with `duplicate: true` and charges nothing, another
//!    request is 409 `IDEMPOTENCY_KEY_REUSED`. This comes before every check of the current state,
//!    so a retry always gets the first answer even when the item is now owned, retired or too dear;
//! 3. the item: 404 `ITEM_NOT_FOUND`; a free item (the characters) 400 `INVALID_PURCHASE`;
//! 4. a member payer must be a current member or have a profile or wallet: 404 `MEMBER_NOT_FOUND`;
//! 5. 409 `ITEM_RETIRED`, `ITEM_NOT_FOR_SALE`, `PAYER_MISMATCH`, `ITEM_OUT_OF_SEASON` (today, by this
//!    computer's own date, is outside the item's `availability`), `ITEM_LOCKED` (a required item the
//!    treasury does not own), `ALREADY_OWNED` (non-stackable) / `OWNED_LIMIT` (stackable at
//!    `maxOwned`), counted per owner, then `INSUFFICIENT_FUNDS` naming balance and price;
//! 6. the ledger entry (`ledger::append`, the balance trigger takes the price in the same
//!    statement and refuses an overdraft on its own) and the owned item.
//!
//! The stored response is not kept anywhere: it is rebuilt from the ledger row, its owned item and
//! the balances summed up to that row (`ledger::balances_through`), which are exactly the balances
//! right after the first purchase.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde_json::{Value, json};

use super::catalog::{self, Catalog, Day, Item, Payer};
use super::events;
use super::ledger::{self, Detail, NewEntry, TREASURY};
use super::{milestones, profile, validate};
use crate::error::{ApiError, ApiResult};
use crate::util;

const INVALID: &str = "INVALID_PURCHASE";

/// A checked `PurchaseRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub item_id: String,
    /// `None`: the treasury pays.
    pub member: Option<String>,
    pub request_id: String,
}

impl Request {
    /// The ledger key of this purchase.
    pub fn entry_key(&self) -> String {
        format!("purchase:{}", self.request_id)
    }

    /// The account that pays and owns: `member:<id>` or `treasury`.
    pub fn account(&self) -> String {
        self.member.as_deref().map_or_else(|| TREASURY.to_string(), ledger::member_account)
    }

    /// The normalized request kept on the ledger row (`request_json`), compared on a retry. The
    /// key itself is not part of it.
    pub fn normalized(&self) -> String {
        let payer = match &self.member {
            Some(agent) => json!({ "kind": "member", "agentId": agent }),
            None => json!({ "kind": "treasury" }),
        };
        json!({ "itemId": self.item_id, "payer": payer }).to_string()
    }
}

/// `requestId`: 8..=64 of `[A-Za-z0-9_-]`.
fn is_request_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Reads a `PurchaseRequest`; anything outside the contract is 400 `INVALID_PURCHASE`. Unknown
/// fields are ignored, like everywhere else.
pub fn parse_request(body: &Value) -> ApiResult<Request> {
    let invalid = |message: &str| ApiError::bad_request(message, INVALID);
    let Some(body) = body.as_object() else {
        return Err(invalid("购买参数无效"));
    };
    let item_id = match body.get("itemId") {
        Some(Value::String(id)) if validate::is_catalog_id(id) => id.clone(),
        _ => return Err(invalid("商品 id 无效")),
    };
    let request_id = match body.get("requestId") {
        Some(Value::String(id)) if is_request_id(id) => id.clone(),
        _ => return Err(invalid("requestId 应为 8–64 位字母、数字、_ 或 -")),
    };
    let member = match body.get("payer").and_then(Value::as_object) {
        Some(payer) if payer.get("kind") == Some(&json!("treasury")) => None,
        Some(payer) if payer.get("kind") == Some(&json!("member")) => match payer.get("agentId") {
            Some(Value::String(agent)) if validate::is_agent_id(agent) => Some(agent.clone()),
            _ => return Err(invalid("付款成员 id 无效")),
        },
        _ => return Err(invalid("付款方只能是成员或金库")),
    };
    Ok(Request { item_id, member, request_id })
}

/// The `PurchaseResponse` of the purchase written as ledger row `ledger_id`.
pub fn response(conn: &Connection, ledger_id: i64, duplicate: bool) -> ApiResult<Value> {
    let entry = ledger::entry(conn, ledger_id)?.ok_or_else(|| ApiError::internal("purchase entry is missing"))?;
    let owned = ledger::owned_by_entry(conn, ledger_id)?.ok_or_else(|| ApiError::internal("owned item of a purchase is missing"))?;
    Ok(json!({ "entry": entry, "owned": owned, "balances": ledger::balances_through(conn, ledger_id)?, "duplicate": duplicate }))
}

fn conflict(message: String, code: &'static str) -> ApiError {
    ApiError::conflict(message, Some(code))
}

/// How many copies of `item_id` the account `owner` holds.
fn owned_count(conn: &Connection, owner: &str, item_id: &str) -> ApiResult<u32> {
    Ok(conn.query_row("SELECT count(*) FROM world_owned_items WHERE owner = ? AND item_id = ?", [owner, item_id], |r| r.get(0))?)
}

fn balance_of(conn: &Connection, account: &str) -> ApiResult<i64> {
    Ok(conn.query_row("SELECT balance FROM world_balances WHERE account = ?", [account], |r| r.get(0)).optional()?.unwrap_or(0))
}

/// A fresh `own_<16 hex>` id.
fn new_owned_id(conn: &Connection) -> ApiResult<String> {
    loop {
        let id = format!("own_{}", util::hex(&util::random_bytes::<8>()));
        let taken = conn.query_row("SELECT 1 FROM world_owned_items WHERE id = ?", [&id], |_| Ok(())).optional()?.is_some();
        if !taken {
            return Ok(id);
        }
    }
}

/// Stores the item the ledger entry `ledger_id` (a purchase or a reward) brought to `owner`.
pub(super) fn store_owned(conn: &Connection, item_id: &str, owner: &str, ledger_id: i64, now: i64) -> ApiResult<()> {
    conn.execute(
        "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES (?, ?, ?, ?, ?)",
        rusqlite::params![new_owned_id(conn)?, item_id, owner, ledger_id, now],
    )?;
    Ok(())
}

/// Steps 3–5: why `request` cannot be bought on `today`, if it cannot.
fn refusal(conn: &Connection, request: &Request, item: Option<&Item>, known: bool, today: Day) -> ApiResult<Option<ApiError>> {
    let Some(item) = item else {
        return Ok(Some(ApiError::not_found("商品不存在", Some("ITEM_NOT_FOUND"))));
    };
    if item.is_free() {
        return Ok(Some(ApiError::bad_request("免费物品不用购买", INVALID)));
    }
    if let Some(agent) = &request.member
        && !known
        && profile::stored_member(conn, agent)?.is_none()
        && !profile::has_wallet(conn, agent)?
    {
        return Ok(Some(profile::member_not_found()));
    }
    if item.is_retired() {
        return Ok(Some(conflict("商品已下架".into(), "ITEM_RETIRED")));
    }
    if item.is_reward() {
        return Ok(Some(conflict("这件是里程碑奖励，达成后自动发放，不能购买".into(), "ITEM_NOT_FOR_SALE")));
    }
    let payer_fits = match item.payer {
        Payer::Member => request.member.is_some(),
        Payer::Treasury => request.member.is_none(),
        Payer::Free => false,
    };
    if !payer_fits {
        let who = if item.payer == Payer::Member { "成员自己" } else { "金库" };
        return Ok(Some(conflict(format!("这件商品应由{who}付款"), "PAYER_MISMATCH")));
    }
    if let Some(season) = item.availability.as_ref().filter(|season| !season.contains(today.0, today.1)) {
        return Ok(Some(conflict(format!("这件只在 {}出售", season.text()), "ITEM_OUT_OF_SEASON")));
    }
    for required in item.requires() {
        if owned_count(conn, TREASURY, required)? == 0 {
            return Ok(Some(conflict(format!("需要先拥有 {required}"), "ITEM_LOCKED")));
        }
    }
    let owner = request.account();
    let held = owned_count(conn, &owner, &item.id)?;
    if !item.stackable && held >= 1 {
        return Ok(Some(conflict("已经拥有这件商品".into(), "ALREADY_OWNED")));
    }
    if held >= item.owned_limit() {
        return Ok(Some(conflict(format!("最多拥有 {} 件", item.owned_limit()), "OWNED_LIMIT")));
    }
    let balance = balance_of(conn, &owner)?;
    if balance < item.price {
        let whose = if request.member.is_some() { "余额" } else { "金库余额" };
        return Ok(Some(conflict(format!("{whose} {balance}，价格 {}", item.price), "INSUFFICIENT_FUNDS")));
    }
    Ok(None)
}

/// The purchase inside the caller's transaction, against `catalog`, at the instant `now` on the
/// local date `today` (seasonal items; a retry of a purchase made in season asks neither). Returns the
/// `PurchaseResponse`. A first purchase notes its entry for `LEDGER_APPENDED` (sent once the
/// transaction is committed, with the item as `acquired`); a duplicate notes nothing.
pub fn purchase_in(conn: &Connection, catalog: &Catalog, request: &Request, known: bool, now: i64, today: Day) -> ApiResult<Value> {
    let key = request.entry_key();
    let stored: Option<(i64, Option<String>)> = conn
        .query_row("SELECT id, request_json FROM world_ledger WHERE entry_key = ?", [&key], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if let Some((id, stored_request)) = stored {
        if stored_request.as_deref() != Some(request.normalized().as_str()) {
            return Err(conflict("这个 requestId 已用于另一笔购买".into(), "IDEMPOTENCY_KEY_REUSED"));
        }
        return response(conn, id, true);
    }
    let item = catalog.item(&request.item_id);
    if let Some(error) = refusal(conn, request, item, known, today)? {
        return Err(error);
    }
    let item = item.expect("refusal() answers ITEM_NOT_FOUND for a missing item");
    let (member_delta, treasury_delta) = if request.member.is_some() { (-item.price, 0) } else { (0, -item.price) };
    let normalized = request.normalized();
    let entry = NewEntry {
        entry_key: key,
        agent_id: request.member.as_deref(),
        gross: item.price,
        member_delta,
        treasury_delta,
        detail: Detail::Purchase { item_id: &item.id, request_json: &normalized },
        created_at: now,
    };
    let Some(appended) = ledger::append(conn, &entry)? else {
        // Checked above inside the same transaction; only a concurrent writer outside this
        // kernel could get here, and the ledger refused to write twice.
        return Err(ApiError::internal("purchase key appeared during the purchase"));
    };
    store_owned(conn, &item.id, &request.account(), appended.id, now)?;
    let answer = response(conn, appended.id, false)?;
    events::note_appended(appended.id, &appended.entry_key);
    milestones::settle(conn, milestones::Moment::Purchase);
    Ok(answer)
}

/// Carries out `body` (a `PurchaseRequest`) in one IMMEDIATE transaction against the built-in
/// catalog and returns the `PurchaseResponse`. `known_agents` is the current agent list.
pub fn purchase(conn: &mut Connection, body: &Value, known_agents: &[String]) -> ApiResult<Value> {
    let request = parse_request(body)?;
    let known = request.member.as_ref().is_some_and(|agent| known_agents.contains(agent));
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = util::now_ms();
    let answer = purchase_in(&tx, catalog::builtin(), &request, known, now, catalog::today(now))?;
    tx.commit()?;
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;

    use super::*;
    use crate::world::ledger::Reconciled;

    const WORKER: &str = "codex";
    const SHIRT: &str = "apparel.top.shirt-red"; // 120, member, not stackable
    const DUCK: &str = "apparel.desk.duck-yellow"; // 70
    const BOOKS: &str = "furniture.books"; // 100, treasury, stackable to 6

    fn paid(conn: &Connection, agent: &str, run: &str, tier: i64) {
        let gross = 100 * tier;
        ledger::append(
            conn,
            &NewEntry {
                entry_key: format!("salary:{run}:t"),
                agent_id: Some(agent),
                gross,
                member_delta: gross - gross / 10,
                treasury_delta: gross / 10,
                detail: Detail::Salary {
                    run_id: run,
                    task_id: "t",
                    session_id: "s",
                    task_title: "t",
                    base_tier: tier,
                    rework_count: 0,
                    final_tier: tier,
                    pay_multiplier_pct: 100,
                    treasury_pct: 10,
                },
                created_at: 1,
            },
        )
        .unwrap()
        .unwrap();
    }

    /// A day in no season's edge; the tests of the seasons give their own.
    const TODAY: Day = (5, 20);

    fn request(item: &str, member: Option<&str>, id: &str) -> Request {
        Request { item_id: item.into(), member: member.map(str::to_string), request_id: id.into() }
    }

    fn buy(conn: &mut Connection, catalog: &Catalog, request: &Request, known: bool) -> ApiResult<Value> {
        buy_on(conn, catalog, request, known, TODAY)
    }

    fn buy_on(conn: &mut Connection, catalog: &Catalog, request: &Request, known: bool, today: Day) -> ApiResult<Value> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
        let answer = purchase_in(&tx, catalog, request, known, 42, today)?;
        tx.commit().unwrap();
        Ok(answer)
    }

    fn code(result: ApiResult<Value>) -> (u16, &'static str) {
        let error = result.expect_err("refused");
        (error.status.as_u16(), error.code.unwrap_or_default())
    }

    /// Everything a refused purchase must leave unchanged.
    fn world_state(conn: &Connection) -> (Value, Vec<Value>, i64) {
        (ledger::balances(conn).unwrap(), ledger::inventory(conn).unwrap(), ledger::head(conn).unwrap())
    }

    /// A world where codex earned 270 + 90 = 360 and the treasury 40.
    fn funded(label: &str) -> util::TestConn {
        let conn = util::test_conn(label);
        paid(&conn, WORKER, "r1", 3);
        paid(&conn, WORKER, "r2", 1);
        conn
    }

    #[test]
    fn requests_outside_the_contract_are_invalid_purchase() {
        let good = json!({ "itemId": SHIRT, "payer": { "kind": "member", "agentId": WORKER }, "requestId": "req-12345678" });
        assert_eq!(parse_request(&good).unwrap(), request(SHIRT, Some(WORKER), "req-12345678"));
        let treasury =
            json!({ "itemId": BOOKS, "payer": { "kind": "treasury", "agentId": "ignored" }, "requestId": "abcdefgh", "extra": 1 });
        assert_eq!(parse_request(&treasury).unwrap(), request(BOOKS, None, "abcdefgh"));
        assert!(parse_request(&json!({ "itemId": SHIRT, "payer": { "kind": "treasury" }, "requestId": "x".repeat(64) })).is_ok());
        let with = |key: &str, value: Value| {
            let mut body = good.clone();
            body[key] = value;
            body
        };
        let without = |key: &str| {
            let mut body = good.clone();
            body.as_object_mut().unwrap().remove(key);
            body
        };
        for bad in [
            json!([1]),
            json!("x"),
            with("requestId", json!("short7c")),
            with("requestId", json!("x".repeat(65))),
            with("requestId", json!("has space here")),
            with("requestId", json!("semi;colon!")),
            with("requestId", json!(12345678)),
            without("requestId"),
            without("itemId"),
            without("payer"),
            with("itemId", json!("Apparel/Top")),
            with("itemId", json!("")),
            with("itemId", json!(42)),
            with("payer", json!({ "kind": "bank" })),
            with("payer", json!({ "kind": "member" })),
            with("payer", json!({ "kind": "member", "agentId": "a b" })),
            with("payer", json!("treasury")),
        ] {
            let error = parse_request(&bad).unwrap_err();
            assert_eq!((error.status, error.code), (StatusCode::BAD_REQUEST, Some(INVALID)), "{bad}");
        }
    }

    #[test]
    fn a_member_and_the_treasury_buy_in_one_step_each() {
        let mut conn = funded("world-purchase-buy");
        let catalog = catalog::builtin();
        let _ = events::take_pending();
        let first = buy(&mut conn, catalog, &request(SHIRT, Some(WORKER), "req-shirt-1"), true).unwrap();
        let owned = first["owned"].clone();
        assert!(owned["id"].as_str().unwrap().starts_with("own_") && owned["id"].as_str().unwrap().len() == 20);
        assert!(owned["id"].as_str().unwrap()[4..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert_eq!(
            first,
            json!({
                "entry": { "id": 3, "kind": "purchase", "createdAt": 42, "agentId": WORKER, "gross": 120, "memberDelta": -120, "treasuryDelta": 0,
                           "purchase": { "itemId": SHIRT, "ownedId": owned["id"], "requestId": "req-shirt-1" } },
                "owned": { "id": owned["id"], "itemId": SHIRT, "owner": "member:codex", "acquiredAt": 42, "ledgerId": 3 },
                "balances": { "treasury": 40, "members": { WORKER: 240 } },
                "duplicate": false,
            })
        );
        assert_eq!(events::take_pending().iter().map(|a| a.id).collect::<Vec<_>>(), vec![3], "noted for LEDGER_APPENDED");
        let event =
            ledger::appended_event(&conn, &[events::Appended { id: 3, entry_key: "purchase:req-shirt-1".into() }]).unwrap().unwrap();
        assert_eq!(
            (event["entries"][0].clone(), event["acquired"].clone(), event["balances"].clone()),
            (first["entry"].clone(), json!([owned]), first["balances"].clone())
        );

        // The treasury has 40; three more salaries bring it to 130.
        for i in 0..3 {
            paid(&conn, "claude", &format!("t{i}"), 3);
        }
        let books = buy(&mut conn, catalog, &request(BOOKS, None, "req-books-1"), false).unwrap();
        assert_eq!(
            (books["entry"]["agentId"].clone(), books["entry"]["treasuryDelta"].clone(), books["owned"]["owner"].clone()),
            (Value::Null, json!(-100), json!("treasury"))
        );
        assert_eq!(books["balances"]["treasury"], 30);
        assert_eq!(ledger::reconcile(&conn).unwrap(), Reconciled::Consistent);
    }

    #[test]
    fn insufficient_funds_names_balance_and_price_and_changes_nothing() {
        let mut conn = funded("world-purchase-funds");
        let catalog = catalog::builtin();
        let before = world_state(&conn);
        let error = buy(&mut conn, catalog, &request(SHIRT, Some("claude"), "req-poor-001"), true).unwrap_err();
        assert_eq!((error.status.as_u16(), error.code, error.message.as_str()), (409, Some("INSUFFICIENT_FUNDS"), "余额 0，价格 120"));
        let error = buy(&mut conn, catalog, &request(BOOKS, None, "req-poor-002"), false).unwrap_err();
        assert_eq!((error.code, error.message.as_str()), (Some("INSUFFICIENT_FUNDS"), "金库余额 40，价格 100"));
        assert_eq!(world_state(&conn), before);
        // Exactly the balance is enough: 360 - 120 - 120 - 120 = 0, never below.
        for (i, item) in ["apparel.top.shirt-red", "apparel.top.shirt-yellow", "apparel.top.shirt-green"].into_iter().enumerate() {
            buy(&mut conn, catalog, &request(item, Some(WORKER), &format!("req-even-{i:03}")), true).unwrap();
        }
        assert_eq!(ledger::balances(&conn).unwrap()["members"][WORKER], 0);
        assert_eq!(code(buy(&mut conn, catalog, &request(DUCK, Some(WORKER), "req-even-999"), true)), (409, "INSUFFICIENT_FUNDS"));
    }

    #[test]
    fn every_refusal_has_its_code_and_changes_nothing() {
        let mut conn = funded("world-purchase-refusals");
        let mut catalog = catalog::builtin().clone();
        // A test catalog with one retired shirt (the first shipped catalog retires nothing).
        catalog.items.iter_mut().find(|i| i.id == "apparel.top.shirt-teal").unwrap().retired = Some(true);
        let before = world_state(&conn);
        let cases: [(Request, bool, u16, &str); 9] = [
            (request("apparel.top.no-such-item", Some(WORKER), "req-case-001"), true, 404, "ITEM_NOT_FOUND"),
            (request("character.male-a", Some(WORKER), "req-case-002"), true, 400, "INVALID_PURCHASE"),
            (request("character.male-a", None, "req-case-003"), true, 400, "INVALID_PURCHASE"),
            (request(SHIRT, Some("no-such-member"), "req-case-004"), false, 404, "MEMBER_NOT_FOUND"),
            (request("apparel.top.shirt-teal", Some(WORKER), "req-case-005"), true, 409, "ITEM_RETIRED"),
            (request(BOOKS, Some(WORKER), "req-case-006"), true, 409, "PAYER_MISMATCH"),
            (request(SHIRT, None, "req-case-007"), true, 409, "PAYER_MISMATCH"),
            (request("room.lounge", None, "req-case-008"), true, 409, "ITEM_LOCKED"),
            (request("room.rooftop", None, "req-case-009"), true, 409, "ITEM_LOCKED"),
        ];
        for (req, known, status, expected) in cases {
            assert_eq!(code(buy(&mut conn, &catalog, &req, known)), (status, expected), "{req:?}");
        }
        assert_eq!(world_state(&conn), before);
        // An uninstalled member with a wallet still pays; one with only a profile too (it then has 0).
        assert!(buy(&mut conn, &catalog, &request(DUCK, Some(WORKER), "req-case-010"), false).is_ok());
        conn.execute("INSERT INTO member_profiles (agent_id, revision, created_at, updated_at) VALUES ('ghost', 1, 1, 1)", []).unwrap();
        assert_eq!(code(buy(&mut conn, &catalog, &request(DUCK, Some("ghost"), "req-case-011"), false)), (409, "INSUFFICIENT_FUNDS"));
    }

    #[test]
    fn a_retired_item_is_refused_even_with_money_and_still_shows_when_owned() {
        let mut conn = funded("world-purchase-retired");
        let catalog = catalog::builtin().clone();
        let owned = buy(&mut conn, &catalog, &request(SHIRT, Some(WORKER), "req-before-retire"), true).unwrap();
        let mut retired = catalog.clone();
        retired.items.iter_mut().find(|i| i.id == DUCK).unwrap().retired = Some(true);
        retired.items.iter_mut().find(|i| i.id == SHIRT).unwrap().retired = Some(true);
        let before = world_state(&conn);
        assert_eq!(code(buy(&mut conn, &retired, &request(DUCK, Some(WORKER), "req-after-retire"), true)), (409, "ITEM_RETIRED"));
        assert_eq!(world_state(&conn), before);
        // A retry of a purchase made before the item was retired still answers the first response.
        let again = buy(&mut conn, &retired, &request(SHIRT, Some(WORKER), "req-before-retire"), true).unwrap();
        assert_eq!(again["entry"], owned["entry"]);
        assert_eq!(again["duplicate"], true);
    }

    #[test]
    fn a_reward_item_is_never_sold() {
        let mut conn = funded("world-purchase-reward");
        let catalog = catalog::builtin().clone();
        let owned = buy(&mut conn, &catalog, &request(SHIRT, Some(WORKER), "req-before-reward"), true).unwrap();
        let mut rewarded = catalog.clone();
        rewarded.items.iter_mut().find(|i| i.id == DUCK).unwrap().reward = Some(true);
        rewarded.items.iter_mut().find(|i| i.id == SHIRT).unwrap().reward = Some(true);
        let before = world_state(&conn);
        assert_eq!(code(buy(&mut conn, &rewarded, &request(DUCK, Some(WORKER), "req-after-reward"), true)), (409, "ITEM_NOT_FOR_SALE"));
        // ITEM_NOT_FOR_SALE comes before PAYER_MISMATCH.
        assert_eq!(code(buy(&mut conn, &rewarded, &request(DUCK, None, "req-reward-wrong-payer"), true)), (409, "ITEM_NOT_FOR_SALE"));
        assert_eq!(world_state(&conn), before);
        // A retry of a purchase made before the item became a reward still answers the first response.
        let again = buy(&mut conn, &rewarded, &request(SHIRT, Some(WORKER), "req-before-reward"), true).unwrap();
        assert_eq!(again["entry"], owned["entry"]);
        assert_eq!(again["duplicate"], true);
        // ITEM_RETIRED comes before ITEM_NOT_FOR_SALE.
        rewarded.items.iter_mut().find(|i| i.id == DUCK).unwrap().retired = Some(true);
        assert_eq!(code(buy(&mut conn, &rewarded, &request(DUCK, Some(WORKER), "req-retired-reward"), true)), (409, "ITEM_RETIRED"));
    }

    #[test]
    fn a_seasonal_item_is_sold_only_in_its_season_and_stays_usable_after_it() {
        let mut conn = funded("world-purchase-season");
        let mut catalog = catalog::builtin().clone();
        let season = |from: &str, to: &str| Some(catalog::Availability { from: from.into(), to: to.into() });
        // Over the new year, like the winter items.
        catalog.items.iter_mut().find(|i| i.id == DUCK).unwrap().availability = season("12-01", "02-15");
        catalog.items.iter_mut().find(|i| i.id == "furniture.rug-round").unwrap().availability = season("06-01", "08-31");
        let duck = |id: &str| request(DUCK, Some(WORKER), id);
        let before = world_state(&conn);
        for (i, day) in [(11, 30), (2, 16), (7, 1)].into_iter().enumerate() {
            let error = buy_on(&mut conn, &catalog, &duck(&format!("req-season-{i}")), true, day).unwrap_err();
            assert_eq!((error.status.as_u16(), error.code), (409, Some("ITEM_OUT_OF_SEASON")), "{day:?}");
            assert_eq!(error.message, "这件只在 12 月 1 日—2 月 15 日出售");
        }
        // Who pays comes first; the season comes before the money (a rug of 300, the treasury has 40).
        assert_eq!(code(buy_on(&mut conn, &catalog, &request(DUCK, None, "req-season-3"), true, (7, 1))), (409, "PAYER_MISMATCH"));
        let rug = |id: &str| request("furniture.rug-round", None, id);
        assert_eq!(code(buy_on(&mut conn, &catalog, &rug("req-season-4"), true, (9, 1))), (409, "ITEM_OUT_OF_SEASON"));
        assert_eq!(code(buy_on(&mut conn, &catalog, &rug("req-season-5"), true, (8, 31))), (409, "INSUFFICIENT_FUNDS"));
        assert_eq!(world_state(&conn), before);

        // In season on every kind of day: the first, over the new year, the last. A refused request id is free again.
        for (agent, day) in [(WORKER, (12, 1)), ("claude", (1, 1)), ("gemini", (2, 15))] {
            paid(&conn, agent, &format!("season-{agent}"), 3);
            buy_on(&mut conn, &catalog, &request(DUCK, Some(agent), &format!("req-in-{agent}")), true, day).unwrap();
        }
        // Its season over: the retry still gets the first answer, and the member puts it on.
        let owned_before = world_state(&conn);
        let again = buy_on(&mut conn, &catalog, &duck("req-in-codex"), true, (7, 1)).unwrap();
        assert_eq!(again["duplicate"], true);
        let worn = crate::world::equip::equip(&mut conn, WORKER, "desk", &json!({ "ownedId": again["owned"]["id"] }), true);
        assert!(worn.is_ok(), "{worn:?}");
        assert_eq!(world_state(&conn), owned_before);
    }

    /// Six seasons a year: whatever day this runs, most of these are out of season by the computer's own date.
    #[test]
    fn whatever_was_bought_in_season_costs_its_price_and_is_there_and_worn_all_year() {
        let mut conn = funded("world-purchase-all-year");
        for i in 0..120 {
            paid(&conn, WORKER, &format!("year{i}"), 3);
        }
        let catalog = catalog::builtin();
        let seasonal: Vec<&Item> = catalog.items.iter().filter(|i| i.availability.is_some()).collect();
        let mut starts: Vec<&str> = seasonal.iter().map(|i| i.availability.as_ref().unwrap().from.as_str()).collect();
        starts.sort_unstable();
        starts.dedup();
        assert_eq!(starts.len(), 6);
        let mut bought = Vec::new();
        for (i, item) in seasonal.iter().filter(|i| i.slot.is_some()).enumerate() {
            let day = catalog::month_day(&item.availability.as_ref().unwrap().from).unwrap();
            let before = ledger::balances(&conn).unwrap()["members"][WORKER].as_i64().unwrap();
            let answer = buy_on(&mut conn, catalog, &request(&item.id, Some(WORKER), &format!("req-year-{i:04}")), true, day).unwrap();
            let after = ledger::balances(&conn).unwrap()["members"][WORKER].as_i64().unwrap();
            assert_eq!(before - after, item.price, "{}", item.id);
            bought.push((*item, answer["owned"]["id"].as_str().unwrap().to_string()));
        }
        assert!(bought.len() > 20, "{}", bought.len());
        let listed = ledger::inventory(&conn).unwrap();
        assert_eq!(
            listed.iter().map(|o| (o["itemId"].as_str().unwrap(), o["id"].as_str().unwrap())).collect::<Vec<_>>(),
            bought.iter().map(|(item, id)| (item.id.as_str(), id.as_str())).collect::<Vec<_>>()
        );
        for (item, id) in &bought {
            let worn = crate::world::equip::equip(&mut conn, WORKER, item.slot.as_deref().unwrap(), &json!({ "ownedId": id }), true);
            assert!(worn.is_ok(), "{}: {worn:?}", item.id);
        }
    }

    #[test]
    fn owned_items_are_counted_per_owner_against_stacking_and_the_limit() {
        let mut conn = funded("world-purchase-owned");
        for i in 0..20 {
            paid(&conn, "claude", &format!("rich{i}"), 3);
        }
        let catalog = catalog::builtin();
        buy(&mut conn, catalog, &request(DUCK, Some(WORKER), "req-own-0001"), true).unwrap();
        assert_eq!(code(buy(&mut conn, catalog, &request(DUCK, Some(WORKER), "req-own-0002"), true)), (409, "ALREADY_OWNED"));
        // Another member may own the same item.
        buy(&mut conn, catalog, &request(DUCK, Some("claude"), "req-own-0003"), true).unwrap();
        // Treasury: 40 + 20 × 30 = 640; books (100, stackable to 6).
        for i in 0..6 {
            buy(&mut conn, catalog, &request(BOOKS, None, &format!("req-books-{i:03}")), false).unwrap();
        }
        let before = world_state(&conn);
        assert_eq!(code(buy(&mut conn, catalog, &request(BOOKS, None, "req-books-999"), false)), (409, "OWNED_LIMIT"));
        assert_eq!(world_state(&conn), before);
        // An unlocked room: the first room, then the next one needs it.
        assert_eq!(code(buy(&mut conn, catalog, &request("room.lounge", None, "req-room-0001"), false)), (409, "ITEM_LOCKED"));
    }

    #[test]
    fn the_same_request_id_answers_the_first_response_and_charges_nothing() {
        let mut conn = funded("world-purchase-replay");
        let catalog = catalog::builtin();
        let _ = events::take_pending();
        let first = buy(&mut conn, catalog, &request(SHIRT, Some(WORKER), "req-replay-01"), true).unwrap();
        // Something else in between, so the current balances differ from the stored answer's.
        buy(&mut conn, catalog, &request(DUCK, Some(WORKER), "req-replay-02"), true).unwrap();
        let _ = events::take_pending();
        let before = world_state(&conn);
        let replay = buy(&mut conn, catalog, &request(SHIRT, Some(WORKER), "req-replay-01"), true).unwrap();
        let mut expected = first.clone();
        expected["duplicate"] = json!(true);
        assert_eq!(replay, expected, "the first response, with the balances right after it");
        assert_eq!(world_state(&conn), before);
        assert!(events::take_pending().is_empty(), "a duplicate announces nothing");
        // Another request with the same key: refused, nothing changes — whatever else is wrong with it.
        for other in [
            request(DUCK, Some(WORKER), "req-replay-01"),
            request(SHIRT, Some("claude"), "req-replay-01"),
            request(BOOKS, None, "req-replay-01"),
            request("apparel.top.no-such-item", Some(WORKER), "req-replay-01"),
        ] {
            assert_eq!(code(buy(&mut conn, catalog, &other, true)), (409, "IDEMPOTENCY_KEY_REUSED"), "{other:?}");
        }
        assert_eq!(world_state(&conn), before);
    }

    #[test]
    fn a_failure_between_the_ledger_entry_and_the_owned_item_rolls_both_back() {
        let mut conn = funded("world-purchase-atomic");
        let catalog = catalog::builtin();
        let before = world_state(&conn);
        // The owned item cannot be written: the ledger entry, already in, must go with it.
        conn.execute_batch("CREATE TEMP TRIGGER fail_owned BEFORE INSERT ON world_owned_items BEGIN SELECT RAISE(ABORT, 'boom'); END;")
            .unwrap();
        assert!(buy(&mut conn, catalog, &request(SHIRT, Some(WORKER), "req-atomic-01"), true).is_err());
        assert_eq!(world_state(&conn), before, "no charge without the item");
        conn.execute_batch("DROP TRIGGER temp.fail_owned;").unwrap();
        // The ledger entry cannot be written: no item either.
        conn.execute_batch("CREATE TEMP TRIGGER fail_entry BEFORE INSERT ON world_ledger BEGIN SELECT RAISE(ABORT, 'boom'); END;").unwrap();
        assert!(buy(&mut conn, catalog, &request(SHIRT, Some(WORKER), "req-atomic-02"), true).is_err());
        assert_eq!(world_state(&conn), before, "no item without the charge");
        conn.execute_batch("DROP TRIGGER temp.fail_entry;").unwrap();
        // The same request afterwards is a first purchase, charged once.
        buy(&mut conn, catalog, &request(SHIRT, Some(WORKER), "req-atomic-01"), true).unwrap();
        assert_eq!(ledger::balances(&conn).unwrap()["members"][WORKER], 240);
        assert_eq!(ledger::check_inventory(&conn).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_kernel_killed_inside_the_purchase_leaves_neither_charge_nor_item() {
        let dir = util::test_dir("world-purchase-crash");
        {
            let mut conn = crate::db::open_database(&dir).unwrap().conn;
            paid(&conn, WORKER, "r1", 3);
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
            purchase_in(&tx, catalog::builtin(), &request(SHIRT, Some(WORKER), "req-crash-01"), true, 1, TODAY).unwrap();
            assert_eq!(ledger::inventory(&tx).unwrap().len(), 1);
            // Gone before COMMIT: what a kill leaves.
            std::mem::forget(tx);
        }
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 30, "members": { WORKER: 270 } }));
        assert!(ledger::inventory(&conn).unwrap().is_empty());
        assert_eq!(ledger::check_inventory(&conn).unwrap(), Vec::<String>::new());
        // The client's retry is then a first purchase.
        let answer = buy(&mut conn, catalog::builtin(), &request(SHIRT, Some(WORKER), "req-crash-01"), true).unwrap();
        assert_eq!(answer["duplicate"], false);
        assert_eq!(ledger::balances(&conn).unwrap()["members"][WORKER], 150);
    }

    #[test]
    fn the_route_function_runs_in_one_transaction_and_checks_the_member_list() {
        let mut conn = funded("world-purchase-route");
        let body = |payer: Value, id: &str| json!({ "itemId": DUCK, "payer": payer, "requestId": id });
        let known = vec![WORKER.to_string(), "claude".to_string()];
        let answer = purchase(&mut conn, &body(json!({ "kind": "member", "agentId": WORKER }), "req-route-01"), &known).unwrap();
        assert_eq!(answer["duplicate"], false);
        assert!(conn.is_autocommit(), "committed");
        let error = purchase(&mut conn, &body(json!({ "kind": "member", "agentId": "stranger" }), "req-route-02"), &known).unwrap_err();
        assert_eq!(error.code, Some("MEMBER_NOT_FOUND"));
        assert!(conn.is_autocommit(), "rolled back");
        assert_eq!(purchase(&mut conn, &json!({}), &known).unwrap_err().code, Some(INVALID));
    }

    /// xorshift64*, fixed seeds: random purchases, replays and reused keys keep the ledger, the
    /// balances and the owned items consistent.
    #[test]
    fn random_purchases_keep_money_and_items_consistent() {
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                self.0 ^= self.0 >> 12;
                self.0 ^= self.0 << 25;
                self.0 ^= self.0 >> 27;
                self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
            }
            fn below(&mut self, n: usize) -> usize {
                (self.next() % n as u64) as usize
            }
        }
        let catalog = catalog::builtin();
        let items: Vec<&Item> = catalog.items.iter().collect();
        let agents = ["codex", "claude", "gemini"];
        for seed in [0x5eed_0002_u64, 0xfeed_beef, 0x0123_4567_89ab_cdef] {
            let mut conn = util::test_conn("world-purchase-property");
            let mut rng = Rng(seed);
            let mut sent: Vec<Request> = Vec::new();
            for step in 0..300 {
                let at = format!("seed {seed:#x}, step {step}");
                match rng.below(10) {
                    0..=2 => paid(&conn, agents[rng.below(3)], &format!("run{step}"), 1 + rng.below(3) as i64),
                    3..=7 => {
                        let item = items[rng.below(items.len())];
                        let member = if rng.below(2) == 0 { Some(agents[rng.below(3)].to_string()) } else { None };
                        let req = Request { item_id: item.id.clone(), member, request_id: format!("req-{seed:x}-{step}") };
                        // Only written purchases are replayed below; a refused one left no key behind.
                        if buy(&mut conn, catalog, &req, true).is_ok() {
                            sent.push(req);
                        }
                    }
                    _ if !sent.is_empty() => {
                        let original = sent[rng.below(sent.len())].clone();
                        let mut req = original.clone();
                        if rng.below(3) == 0 {
                            req.item_id = items[rng.below(items.len())].id.clone();
                        }
                        let before = world_state(&conn);
                        let answer = buy(&mut conn, catalog, &req, true);
                        assert_eq!(world_state(&conn), before, "{at}: a replay or a reused key changes nothing");
                        if req == original {
                            // The same request again: always the first answer, never a refusal.
                            let answer = answer.unwrap_or_else(|e| panic!("{at}: a replay was refused: {e:?}"));
                            assert_eq!(answer["duplicate"], true, "{at}");
                        } else {
                            assert_eq!(code(answer), (409, "IDEMPOTENCY_KEY_REUSED"), "{at}");
                        }
                    }
                    _ => {}
                }
                let stored = ledger::stored_balances(&conn).unwrap();
                assert_eq!(stored, ledger::ledger_balances(&conn).unwrap(), "{at}: balances are the ledger sums");
                assert!(stored.values().all(|b| *b >= 0), "{at}: no negative balance");
                assert_eq!(ledger::check_inventory(&conn).unwrap(), Vec::<String>::new(), "{at}: one item per purchase and back");
                let purchases: i64 = conn.query_row("SELECT count(*) FROM world_ledger WHERE kind = 'purchase'", [], |r| r.get(0)).unwrap();
                assert_eq!(purchases as usize, ledger::inventory(&conn).unwrap().len(), "{at}");
                for owned in ledger::inventory(&conn).unwrap() {
                    let item = catalog.item(owned["itemId"].as_str().unwrap()).unwrap();
                    let count: i64 = conn
                        .query_row(
                            "SELECT count(*) FROM world_owned_items WHERE owner = ? AND item_id = ?",
                            [owned["owner"].as_str().unwrap(), &item.id],
                            |r| r.get(0),
                        )
                        .unwrap();
                    assert!(count as u32 <= item.owned_limit(), "{at}: {} over its limit", item.id);
                    assert!(!item.is_free(), "{at}");
                }
            }
        }
    }
}
