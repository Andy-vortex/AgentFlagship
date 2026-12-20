use super::*;
use crate::net::stub::{self, Reply};

#[test]
fn addresses_are_read_like_the_typescript_scanner() {
    assert_eq!(origin(Some(" http://127.0.0.1:3425/v1// ")).as_deref(), Some("http://127.0.0.1:3425"));
    assert_eq!(origin(Some("https://relay.example:443/x")).as_deref(), Some("https://relay.example"));
    assert_eq!(origin(Some("http://[::1]:8080")).as_deref(), Some("http://[::1]:8080"));
    assert!(origin(Some("not a url")).is_none());
    assert_eq!(openai_v1("http://127.0.0.1:9/api/"), "http://127.0.0.1:9/v1");
    assert_eq!(openai_v1("http://127.0.0.1:9/V1"), "http://127.0.0.1:9/V1");
    assert!(is_local_name(Some("http://localhost:1")) && !is_local_name(Some("https://relay.example")));
    assert_eq!(
        model_info("vendor/acme:free"),
        json!({"modelId": "vendor/acme:free", "tier": "free", "label": "免费模型", "sourceGroup": "vendor"})
    );
    assert_eq!(model_info("/x")["sourceGroup"], Value::Null);
}

fn binding(id: &'static str, base: Option<&str>) -> Binding {
    Binding { agent_id: id, agent_name: id, base_url: base.map(str::to_string), ..Default::default() }
}

fn files(bindings: Vec<Binding>) -> Files {
    Files { bindings, ccswitch: None, ccswitch_exists: false, ccswitch_granted: false, ccswitch_path: "cc.db".into() }
}

#[tokio::test]
async fn a_local_gateway_is_found_and_probed() {
    let server = stub::start(vec![Reply::json(200, r#"{"data":[{"id":"acme:free"},"acme-large",{"id":"acme-large"}]}"#)]).await;
    let found =
        files(vec![binding("codex", Some(&format!("{}/v1", server.base))), binding("aider", Some(&server.base)), binding("claude", None)]);
    let raw = build(&found, "magpie").await;
    assert_eq!(raw.relays.len(), 3);
    let local = &raw.relays[2];
    let port = server.base.rsplit(':').next().unwrap();
    assert_eq!(local["id"], format!("local-{port}"));
    assert_eq!(local["online"], true);
    assert_eq!(local["models"].as_array().unwrap().len(), 2);
    assert_eq!(local["boundClis"], json!(["codex", "aider"]));
    assert_eq!(raw.bindings[0]["viaRelayId"], local["id"]);
    assert_eq!(raw.bindings[2], json!({"agentId": "claude", "agentName": "claude"}));
    assert_eq!(server.requests.lock().unwrap().len(), 1, "one probe per gateway");

    let saved = vec![json!({"id": "p1", "baseUrl": format!("{}/v1/", server.base)})];
    let mut overrides = Map::new();
    overrides.insert("codex".into(), json!("acme-large"));
    let view = enrich(&raw, &saved, &overrides);
    assert_eq!(view["relays"][2]["importedProviderId"], "p1");
    assert_eq!(view["cliBindings"][0]["overrideModel"], "acme-large");
    assert_eq!(view["cliModelOverrides"]["codex"], "acme-large");
}

#[tokio::test]
async fn addresses_elsewhere_are_never_asked() {
    // A Magpie address found in a config file but not on this machine is listed, not contacted.
    let mut magpie = binding("opencode", Some("http://192.0.2.1:3425/v1"));
    magpie.magpie_base_url = Some("http://192.0.2.1:3425/v1".into());
    magpie.magpie_api_key = Some("magpie-secret".into());
    let raw = build(&files(vec![magpie]), "magpie").await;
    assert_eq!(raw.relays[0]["online"], false);
    assert_eq!(raw.relays[0]["installed"], true);
    assert_eq!(raw.relays[0]["baseUrl"], "http://192.0.2.1:3425/v1");
    assert!(!serde_json::to_string(&raw.relays).unwrap().contains("magpie-secret"));
    let (online, _) = probe("https://relay.example/v1", Some("k")).await;
    assert!(!online);
}

#[tokio::test]
async fn the_magpie_key_goes_only_to_a_local_magpie() {
    let server = stub::start(vec![Reply::json(200, r#"{"data":[]}"#)]).await;
    let mut magpie = binding("opencode", Some(&format!("{}/v1", server.base)));
    magpie.magpie_base_url = magpie.base_url.clone();
    magpie.magpie_api_key = Some("magpie-local-key".into());
    let raw = build(&files(vec![magpie]), "magpie").await;
    assert_eq!(raw.relays[0]["online"], true);
    assert_eq!(raw.relays.len(), 2, "the Magpie address is not listed again as a generic gateway");
    let seen = server.requests.lock().unwrap().join("\n").to_lowercase();
    assert!(seen.contains("authorization: bearer magpie-local-key"));
}

#[test]
fn bindings_are_read_only_with_consent_and_keys_stay_inside() {
    let home = util::test_dir("relay-bindings");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(
        home.join(".claude").join("settings.json"),
        r#"{"model":" m1 ","env":{"ANTHROPIC_BASE_URL":" http://127.0.0.1:9/x// ","ANTHROPIC_AUTH_TOKEN":"secret-token"}}"#,
    )
    .unwrap();
    let without = read_files(&home, &[]);
    assert_eq!(without.bindings.len(), 6);
    assert!(without.bindings[0].current_model.is_none() && without.bindings[0].base_url.is_none());
    let with = read_files(&home, &["claude".to_string()]);
    assert_eq!(with.bindings[0].current_model.as_deref(), Some("m1"));
    assert_eq!(with.bindings[0].base_url.as_deref(), Some("http://127.0.0.1:9/x"));
    assert!(!format!("{:?}", with.bindings).contains("secret-token"));
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_scan_that_outlives_a_consent_change_is_not_kept() {
    // A scan reads files under the consent it started with; when the user withdraws a source
    // while it runs, what it read (keys included) must not come back into the cache.
    let cache = Cache::default();
    let raw = Raw { relays: vec![json!({"id": "magpie"})], bindings: Vec::new(), scanned_at: 1 };
    let started = cache.generation();
    cache.forget();
    assert!(!cache.keep(started, raw.clone(), Some("read-before-withdrawal".into())));
    assert!(!cache.has_snapshot());
    assert_eq!(cache.magpie_key(), "magpie");

    let current = cache.generation();
    assert!(cache.keep(current, raw, Some("read-under-current-consent".into())));
    assert!(cache.has_snapshot());
    assert_eq!(cache.magpie_key(), "read-under-current-consent");
}

#[tokio::test]
async fn relays_elsewhere_are_not_asked_and_say_why() {
    // The consent text speaks of relays on this machine: an address elsewhere found in a config
    // file is neither probed nor sent a key, and the entry says so.
    let mut magpie = binding("opencode", Some("https://relay.example:3425/v1"));
    magpie.magpie_base_url = Some("https://relay.example:3425/v1".into());
    magpie.magpie_api_key = Some("magpie-secret".into());
    let mut found = files(vec![magpie]);
    found.ccswitch_exists = true;
    found.ccswitch_granted = true;
    found.ccswitch =
        Some(ccswitch::Contents { proxy_base_url: Some("https://proxy.example:15721".into()), proxy_enabled: true, channels: Vec::new() });
    let raw = build(&found, "magpie").await;
    assert_eq!(raw.relays[0]["online"], false);
    assert!(raw.relays[0]["summary"].as_str().unwrap().contains("不在本机"), "{}", raw.relays[0]["summary"]);
    assert_eq!(raw.relays[1]["online"], false);
    assert!(raw.relays[1]["summary"].as_str().unwrap().contains("不在本机"), "{}", raw.relays[1]["summary"]);
    assert!(!serde_json::to_string(&raw.relays).unwrap().contains("magpie-secret"));

    // Importing a relay saves its key with its address, so only an address here may be imported.
    for here in ["http://127.0.0.1:3425/v1", "http://localhost:9", "http://[::1]:9", "http://127.0.0.2:9", "http://magpie.localhost:9"] {
        assert!(on_this_machine(here), "{here}");
    }
    for elsewhere in ["https://relay.example:3425/v1", "http://192.0.2.1:3425", "https://localhost.example", "not a url"] {
        assert!(!on_this_machine(elsewhere), "{elsewhere}");
    }
}

#[tokio::test]
async fn n15_ccswitch_is_not_read_without_consent() {
    let home = util::test_dir("relay-ccswitch-consent");
    let db_path = ccswitch::db_path(&home);
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE providers (id TEXT, app_type TEXT, name TEXT, settings_config TEXT, is_current INTEGER);
         INSERT INTO providers VALUES ('ch1', 'claude', 'SecretChannel', '{\"env\":{\"ANTHROPIC_BASE_URL\":\"http://127.0.0.1:9/v1\",\"ANTHROPIC_AUTH_TOKEN\":\"cc-secret\"}}', 1);",
    )
    .unwrap();
    drop(conn);

    let without = read_files(&home, &[]);
    assert!(without.ccswitch_exists);
    assert!(!without.ccswitch_granted);
    assert!(without.ccswitch.is_none());
    let raw = build(&without, "magpie").await;
    let cc = raw.relays.iter().find(|r| r["id"] == "cc-switch").unwrap();
    assert_eq!(cc["online"], false);
    assert_eq!(cc["channels"], json!([]));
    assert!(cc["summary"].as_str().unwrap().contains("同意读取"), "{}", cc["summary"]);
    assert!(!serde_json::to_string(&raw.relays).unwrap().contains("SecretChannel"));
    assert!(!serde_json::to_string(&raw.relays).unwrap().contains("cc-secret"));
}

// TS: external-source-consent.test.ts — consent is per source: one granted source does not open the others
#[test]
fn consent_for_claude_does_not_open_opencode_or_ccswitch() {
    let home = util::test_dir("relay-per-source");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(
        home.join(".claude").join("settings.json"),
        r#"{"model":"claude-model","env":{"ANTHROPIC_BASE_URL":"http://127.0.0.1:9/v1"}}"#,
    )
    .unwrap();
    std::fs::create_dir_all(home.join(".config").join("opencode")).unwrap();
    std::fs::write(
        home.join(".config").join("opencode").join("opencode.json"),
        r#"{"model":"magpie/m1","provider":{"magpie":{"options":{"baseURL":"http://127.0.0.1:3425/v1","apiKey":"magpie-secret-key"}}}}"#,
    )
    .unwrap();
    let db_path = ccswitch::db_path(&home);
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE providers (id TEXT, app_type TEXT, name TEXT, settings_config TEXT, is_current INTEGER);
         INSERT INTO providers VALUES ('ch1', 'claude', 'SecretChannel', '{\"env\":{\"ANTHROPIC_BASE_URL\":\"http://127.0.0.1:9/v1\",\"ANTHROPIC_AUTH_TOKEN\":\"cc-secret\"}}', 1);",
    )
    .unwrap();
    drop(conn);

    let files = read_files(&home, &["claude".to_string()]);
    let claude = files.bindings.iter().find(|b| b.agent_id == "claude").unwrap();
    assert_eq!(claude.current_model.as_deref(), Some("claude-model"));
    assert_eq!(claude.base_url.as_deref(), Some("http://127.0.0.1:9/v1"));

    let opencode = files.bindings.iter().find(|b| b.agent_id == "opencode").unwrap();
    assert!(opencode.base_url.is_none(), "opencode base_url must not be read without consent");
    assert!(opencode.magpie_base_url.is_none(), "opencode magpie_base_url must not be read without consent");
    assert!(opencode.magpie_api_key.is_none(), "opencode magpie_api_key must not be read without consent");
    assert!(files.ccswitch.is_none(), "cc-switch db must not be read without consent");
    assert!(!files.ccswitch_granted);
}
