//! Task graph checks of a plan (`validateTaskGraph` of task-graph.ts). Tasks stay JSON objects so
//! that the stored plan keeps the fields and their order as the TypeScript kernel writes them.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::text::{js_len, js_trim, re};

static VALID_ID: LazyLock<Regex> = LazyLock::new(|| re(r"^[a-zA-Z0-9_-]{1,64}$"));
static BAD_PATH_CHAR: LazyLock<Regex> = LazyLock::new(|| re(r"[\\:*?\[\]\x00-\x1f]"));

fn valid_id(value: &Value) -> bool {
    value.as_str().is_some_and(|v| VALID_ID.is_match(v))
}

fn valid_path(value: &Value) -> bool {
    let Some(path) = value.as_str() else { return false };
    js_len(path) <= 400
        && !BAD_PATH_CHAR.is_match(path)
        && path.split('/').all(|part| !part.is_empty() && part != ".." && part != "." && part.to_lowercase() != ".git")
}

/// Two write scopes touch when one equals the other or contains it. JavaScript also applies
/// Unicode NFC normalisation first; plan paths are ASCII in practice (listed as a difference).
fn overlaps(a: &str, b: &str) -> bool {
    let (x, y) = (a.to_lowercase(), b.to_lowercase());
    x == y || x.starts_with(&format!("{y}/")) || y.starts_with(&format!("{x}/"))
}

const ROLES: [&str; 4] = ["design", "implement", "verify", "docs"];

#[derive(Clone, Copy, Default)]
pub struct GraphOptions {
    pub strict: bool,
    pub full_plan: bool,
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect()
}

fn text_ok(value: &Value) -> bool {
    value.as_str().is_some_and(|t| !js_trim(t).is_empty())
}

fn check_task(task: &Value, known: &mut HashSet<String>, options: GraphOptions) -> Result<(), &'static str> {
    if !task.is_object() || !valid_id(&task["id"]) || known.contains(task["id"].as_str().unwrap_or_default()) {
        return Err("任务 ID 无效或重复");
    }
    known.insert(task["id"].as_str().unwrap_or_default().to_string());
    if !text_ok(&task["title"]) || !text_ok(&task["executionSpec"]) {
        return Err("任务缺少标题或执行规范");
    }
    let present = |key: &str| task.get(key).is_some_and(|v| !v.is_null());
    if present("dependsOn") && !task["dependsOn"].as_array().is_some_and(|a| a.iter().all(valid_id)) {
        return Err("任务依赖格式无效");
    }
    for key in ["targetFiles", "writeScope"] {
        if present(key) && !task[key].as_array().is_some_and(|a| a.len() <= 64 && a.iter().all(valid_path)) {
            return Err("任务文件范围无效");
        }
    }
    let role = task.get("role").filter(|v| !v.is_null());
    if role.is_some_and(|r| !r.as_str().is_some_and(|r| ROLES.contains(&r))) {
        return Err("任务角色无效");
    }
    let role = role.and_then(Value::as_str);
    let scope_len = task["writeScope"].as_array().map_or(0, Vec::len);
    if matches!(role, Some("verify" | "design")) && scope_len > 0 {
        return Err("只读任务的写入范围必须为空");
    }
    if present("expectedArtifacts")
        && !task["expectedArtifacts"]
            .as_array()
            .is_some_and(|a| a.len() <= 24 && a.iter().all(|v| v.as_str().is_some_and(|s| !js_trim(s).is_empty() && js_len(s) <= 400)))
    {
        return Err("预期产物无效");
    }
    if present("acceptanceCriteria")
        && !task["acceptanceCriteria"]
            .as_array()
            .is_some_and(|a| a.len() <= 12 && a.iter().all(|v| v.as_str().is_some_and(|s| !js_trim(s).is_empty() && js_len(s) <= 1000)))
    {
        return Err("任务验收标准无效");
    }
    if options.strict {
        let criteria = task["acceptanceCriteria"].as_array().is_some_and(|a| !a.is_empty());
        let writes = matches!(role, Some("implement" | "docs"));
        if !criteria || role.is_none() || !task["dependsOn"].is_array() || !task["writeScope"].is_array() || (writes && scope_len == 0) {
            return Err("规划任务缺少角色、依赖、写入范围或验收标准");
        }
    }
    Ok(())
}

struct Closure<'a> {
    deps: &'a HashMap<String, Vec<String>>,
    cache: HashMap<String, HashSet<String>>,
}

impl Closure<'_> {
    fn of(&mut self, id: &str, parents: &HashSet<String>) -> Result<HashSet<String>, &'static str> {
        if let Some(found) = self.cache.get(id) {
            return Ok(found.clone());
        }
        if parents.contains(id) {
            return Err("任务依赖有循环");
        }
        let deps = self.deps.get(id).ok_or("任务依赖指向不存在的任务")?.clone();
        let mut branch = parents.clone();
        branch.insert(id.to_string());
        let mut all = HashSet::new();
        for dep in deps {
            all.extend(self.of(&dep, &branch)?);
            all.insert(dep);
        }
        self.cache.insert(id.to_string(), all.clone());
        Ok(all)
    }
}

/// Checks a plan's tasks and returns them with `targetFiles` filled in, duplicate and inherited
/// dependencies removed and, outside strict mode, a dependency added between tasks whose write
/// scopes overlap.
pub fn validate(tasks: &[Value], options: GraphOptions) -> Result<Vec<Value>, &'static str> {
    if tasks.is_empty() || tasks.len() > if options.full_plan { 120 } else { 12 } {
        return Err("每轮方案必须包含 1–12 个子任务");
    }
    let mut known = HashSet::new();
    let mut result: Vec<Map<String, Value>> = Vec::with_capacity(tasks.len());
    for task in tasks {
        check_task(task, &mut known, options)?;
        let mut copy = task.as_object().cloned().unwrap_or_default();
        if copy.get("targetFiles").is_none_or(Value::is_null) {
            copy.insert("targetFiles".into(), json!([]));
        }
        let mut seen = HashSet::new();
        let deps: Vec<String> = strings(&task["dependsOn"]).into_iter().filter(|d| seen.insert(d.clone())).collect();
        copy.insert("dependsOn".into(), json!(deps));
        result.push(copy);
    }
    let id_of = |t: &Map<String, Value>| t["id"].as_str().unwrap_or_default().to_string();
    let deps_of = |result: &[Map<String, Value>]| -> HashMap<String, Vec<String>> {
        result.iter().map(|t| (id_of(t), strings(&t["dependsOn"]))).collect()
    };
    let mut deps = deps_of(&result);
    let mut closure = Closure { deps: &deps, cache: HashMap::new() };
    for t in &result {
        closure.of(&id_of(t), &HashSet::new())?;
    }
    let mut cache = closure.cache;
    for i in 0..result.len() {
        for j in 0..i {
            let (t, earlier) = (&result[i], &result[j]);
            let (scope, earlier_scope) = (t.get("writeScope").filter(|v| !v.is_null()), earlier.get("writeScope").filter(|v| !v.is_null()));
            let unsafe_pair = match (scope, earlier_scope) {
                (Some(a), Some(b)) => strings(a).iter().any(|x| strings(b).iter().any(|y| overlaps(x, y))),
                _ => true,
            };
            if !unsafe_pair {
                continue;
            }
            let mut closure = Closure { deps: &deps, cache: std::mem::take(&mut cache) };
            let related = closure.of(&id_of(t), &HashSet::new())?.contains(&id_of(earlier))
                || closure.of(&id_of(earlier), &HashSet::new())?.contains(&id_of(t));
            cache = closure.cache;
            if related {
                continue;
            }
            if options.strict {
                return Err("无依赖的任务写入范围重叠");
            }
            let earlier_id = id_of(earlier);
            let mut list = strings(&result[i]["dependsOn"]);
            list.push(earlier_id);
            result[i].insert("dependsOn".into(), json!(list));
            deps = deps_of(&result);
            cache.clear();
        }
        let list = strings(&result[i]["dependsOn"]);
        let mut closure = Closure { deps: &deps, cache: std::mem::take(&mut cache) };
        let mut keep = Vec::new();
        for dep in &list {
            let mut inherited = false;
            for other in list.iter().filter(|o| *o != dep) {
                if closure.of(other, &HashSet::new())?.contains(dep) {
                    inherited = true;
                    break;
                }
            }
            if !inherited {
                keep.push(dep.clone());
            }
        }
        cache = closure.cache;
        if keep.len() != list.len() {
            result[i].insert("dependsOn".into(), json!(keep));
            // The JavaScript code keeps its closure cache here: removing an inherited edge does
            // not change any task's ancestors.
            deps = deps_of(&result);
        }
    }
    Ok(result.into_iter().map(Value::Object).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, scope: &[&str], deps: &[&str]) -> Value {
        json!({"id": id, "role": "implement", "title": "t", "executionSpec": "s", "writeScope": scope,
               "dependsOn": deps, "acceptanceCriteria": ["ok"]})
    }

    #[test]
    fn accepts_a_valid_graph_and_fills_defaults() {
        let out = validate(
            &[task("a", &["src/a.ts"], &[]), task("b", &["src/b.ts"], &["a", "a"])],
            GraphOptions { strict: true, full_plan: true },
        )
        .unwrap();
        assert_eq!(out[1]["dependsOn"], json!(["a"]));
        assert_eq!(out[0]["targetFiles"], json!([]));
    }

    #[test]
    fn rejects_bad_graphs_with_the_typescript_messages() {
        let strict = GraphOptions { strict: true, full_plan: true };
        assert_eq!(validate(&[], strict), Err("每轮方案必须包含 1–12 个子任务"));
        assert_eq!(validate(&[task("a", &["x"], &[]), task("a", &["y"], &[])], strict), Err("任务 ID 无效或重复"));
        assert_eq!(validate(&[task("a", &["x"], &["b"]), task("b", &["y"], &["a"])], strict), Err("任务依赖有循环"));
        assert_eq!(validate(&[task("a", &["x"], &["zz"])], strict), Err("任务依赖指向不存在的任务"));
        assert_eq!(validate(&[task("a", &["../x"], &[])], strict), Err("任务文件范围无效"));
        assert_eq!(validate(&[task("a", &["src"], &[]), task("b", &["src/x"], &[])], strict), Err("无依赖的任务写入范围重叠"));
        let mut verify = task("v", &["a"], &[]);
        verify["role"] = json!("verify");
        assert_eq!(validate(&[verify], strict), Err("只读任务的写入范围必须为空"));
        let mut missing = task("m", &["a"], &[]);
        missing.as_object_mut().unwrap().remove("acceptanceCriteria");
        assert_eq!(validate(&[missing], strict), Err("规划任务缺少角色、依赖、写入范围或验收标准"));
    }

    #[test]
    fn loose_mode_orders_overlapping_writes_and_drops_inherited_edges() {
        let out =
            validate(&[task("a", &["src"], &[]), task("b", &["src/x"], &[]), task("c", &["src/x/z"], &["a"])], GraphOptions::default())
                .unwrap();
        assert_eq!(out[1]["dependsOn"], json!(["a"]));
        // c already depends on a; the overlap with b adds b, and a is then inherited through b.
        assert_eq!(out[2]["dependsOn"], json!(["b"]));
    }

    #[test]
    fn rejects_more_than_twelve_tasks_sends_unscoped_to_serial_lane_and_allows_readonly_empty_scope() {
        // >12 tasks rejected in round mode (full_plan: false)
        let thirteen: Vec<Value> = (0..13).map(|i| task(&format!("t{i}"), &[&format!("src/t{i}.ts")], &[])).collect();
        assert_eq!(validate(&thirteen, GraphOptions::default()), Err("每轮方案必须包含 1–12 个子任务"));

        // Independent scoped tasks run concurrently; unscoped legacy write goes to serial lane
        let mut unscoped = task("c", &[], &[]);
        unscoped.as_object_mut().unwrap().remove("writeScope");
        let out = validate(
            &[task("a", &["src/a.ts"], &[]), task("b", &["src/b.ts"], &[]), unscoped, task("d", &["src/d.ts"], &[])],
            GraphOptions::default(),
        )
        .unwrap();
        let deps: Vec<&Value> = out.iter().map(|t| &t["dependsOn"]).collect();
        assert_eq!(deps, vec![&json!([]), &json!([]), &json!(["a", "b"]), &json!(["c"])]);

        // Read-only roles (verify/design) do not require a non-empty writeScope even in strict mode,
        // whereas implement/docs do.
        let strict = GraphOptions { strict: true, full_plan: false };
        for role in ["verify", "design"] {
            let mut ro = task("ro", &[], &[]);
            ro["role"] = json!(role);
            assert!(validate(&[ro], strict).is_ok(), "role {role} should accept empty writeScope");
        }
        for role in ["implement", "docs"] {
            let mut rw = task("rw", &[], &[]);
            rw["role"] = json!(role);
            assert_eq!(validate(&[rw], strict), Err("规划任务缺少角色、依赖、写入范围或验收标准"));
        }
    }
}
