use super::*;

fn library() -> (crate::util::TestDir, Library) {
    let data = crate::util::test_dir("skills");
    let lib = Library::open(&data);
    (data, lib)
}

#[test]
fn ids_are_the_typescript_ones() {
    assert_eq!(skill_id("superpowers.md"), "skill_895853a205");
}

#[test]
fn seeds_the_defaults_once_and_respects_deletions() {
    let (data, lib) = library();
    let skills = lib.list(None);
    assert_eq!(skills.len(), 5);
    assert!(skills[0].is_prerequisite && skills[1].is_prerequisite, "prerequisite skills come first");
    assert_eq!(skills.iter().find(|s| s.filename == "superpowers.md").unwrap().scope.as_deref(), Some("supervisor"));
    let manifest: Vec<String> = serde_json::from_slice(&std::fs::read(data.join("skills/.seeded-defaults.json")).unwrap()).unwrap();
    assert_eq!(manifest.len(), 5);
    let qa = skills.iter().find(|s| s.filename == "qa-verification.md").unwrap();
    assert!(lib.delete(&qa.id));
    let again = Library::open(&data);
    assert_eq!(again.list(None).len(), 4, "a deleted default skill is not seeded again");
    std::fs::remove_dir_all(&data).unwrap();
}

#[test]
fn legacy_planning_skill_is_upgraded_and_missing_rule_appended() {
    let data = crate::util::test_dir("skills-upgrade");
    let dir = data.join("skills");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("superpowers.md"),
        format!("---\nname: old\nenabled: false\nprerequisite: true\n---\n{}\nbody", defaults::LEGACY_SUPERPOWERS_HEADING),
    )
    .unwrap();
    std::fs::write(dir.join("superpowers-worker.md"), "# Superpowers worker\n").unwrap();
    let lib = Library::open(&data);
    let skills = lib.list(None);
    let planning = skills.iter().find(|s| s.filename == "superpowers.md").unwrap();
    assert!(!planning.enabled, "the user's switch is kept");
    assert!(planning.content.contains("scope: supervisor"));
    let worker = std::fs::read_to_string(dir.join("superpowers-worker.md")).unwrap();
    assert!(worker.starts_with("# Superpowers worker\n- [ ] 禁止自动落盘回答"));
    std::fs::remove_dir_all(&data).unwrap();
}

#[test]
fn file_names_are_sanitized_like_the_typescript_kernel() {
    assert_eq!(sanitize_filename(" notes ", 1), "notes.md");
    assert_eq!(sanitize_filename("a/b/Guide.MD", 1), "Guide.MD");
    assert_eq!(sanitize_filename("../../etc/passwd", 1), "passwd.md");
    assert_eq!(sanitize_filename("a b:c", 1), "a-b-c.md");
    assert_eq!(sanitize_filename("", 7), "skill-7.md");
    assert_eq!(sanitize_filename("/", 7), "skill-7.md");
    // The TypeScript character class allows U+005F..U+4E00 and U+9FA5 but not the CJK block between.
    assert_eq!(sanitize_filename("技能", 1), "--.md");
    assert_eq!(sanitize_filename("é_x", 1), "é_x.md");
}

#[test]
fn front_matter_is_read_in_its_three_trigger_forms() {
    let p = parse_front_matter(
        "---\nname: \"N\"\ndescription: 'D'\ntriggers: [a, \"b\"]\nprerequisite: true\nscope: Worker\n---\n\n# H\nbody",
        "f",
    );
    assert_eq!(
        (p.name.as_deref(), p.description.as_str(), p.triggers.clone(), p.prerequisite, p.scope),
        (Some("N"), "D", vec!["a".to_string(), "b".into()], true, "worker")
    );
    assert_eq!(p.body, "# H\nbody");
    let list = parse_front_matter("---\ntriggers:\n  - x\n  - 'y'\nenabled: false\n---\n# Title\n", "f");
    assert_eq!((list.triggers, list.enabled, list.name.as_deref()), (vec!["x".to_string(), "y".into()], false, Some("Title")));
    let plain = parse_front_matter("triggers: a, b", "fallback");
    assert_eq!(plain.name.as_deref(), Some("fallback"));
    let comma = parse_front_matter("---\ntriggers: a, b\n---\n", "f");
    assert_eq!(comma.triggers, vec!["a".to_string(), "b".into()]);
}

#[test]
fn upsert_import_and_duplicates() {
    let (data, lib) = library();
    let created = lib.upsert(&json!({"name": "contract-skill", "description": "契约", "content": "# 技能\n做事"}), 1).unwrap();
    assert_eq!(created.filename, "contract-skill.md");
    assert_eq!(created.content, "---\nname: \"contract-skill\"\ndescription: \"契约\"\ntriggers: []\nenabled: true\n---\n\n# 技能\n做事\n");
    let again = lib.upsert(&json!({"name": "contract-skill", "content": "x"}), 1).unwrap_err();
    assert_eq!(again.message, "同名技能已存在，请编辑原有技能");
    let edited = lib.upsert(&json!({"id": created.id, "name": "renamed", "content": "new", "enabled": false}), 1).unwrap();
    assert_eq!((edited.filename.as_str(), edited.name.as_str(), edited.enabled), ("contract-skill.md", "renamed", false));
    let imported = lib.import(&json!({"filename": "imported.md", "content": "# 导入\n内容"}), 1).unwrap();
    assert_eq!((imported.name.as_str(), imported.description.as_str()), ("导入", "导入技能 (imported.md)"));
    assert!(lib.import(&json!({"filename": "imported.md", "content": "x"}), 1).is_err());
    assert!(lib.delete(&imported.id));
    assert!(!lib.delete(&imported.id));
    std::fs::remove_dir_all(&data).unwrap();
}

#[test]
fn project_skills_override_global_ones_by_file_name() {
    let (data, lib) = library();
    let ws = data.join("ws");
    std::fs::create_dir_all(ws.join(".agenthub/skills")).unwrap();
    std::fs::write(ws.join(".agenthub/skills/UI-Precision.md"), "# 项目 UI\n").unwrap();
    let skills = lib.list(Some(&ws));
    assert_eq!(skills.len(), 5);
    let ui = skills.iter().find(|s| s.filename.eq_ignore_ascii_case("ui-precision.md")).unwrap();
    assert_eq!((ui.source, ui.name.as_str()), ("workspace", "项目 UI"));
    std::fs::remove_dir_all(&data).unwrap();
}

#[test]
fn best_match_needs_a_real_hit() {
    let (data, lib) = library();
    let skills = lib.list(None);
    assert_eq!(Library::best_match(&skills, "修一下这个 react 组件的样式").unwrap().filename, "ui-precision.md");
    assert!(Library::best_match(&skills, "你好").is_none());
    std::fs::remove_dir_all(&data).unwrap();
}
