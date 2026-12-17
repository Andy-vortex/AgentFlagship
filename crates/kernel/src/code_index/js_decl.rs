//! Imports and re-exports, classes, interfaces, type aliases, enums, namespaces, variables and top-level expressions of
//! the declaration scanner in `js.rs` (the rest of `parseTypeScriptOrJsFile`).

use super::*;

impl P<'_> {
    pub(super) fn import(&mut self, i: usize) -> usize {
        let mut j = i + 1;
        if self.is(j, "type") && (matches!(self.s(j + 1), "{" | "*") || (self.ident(j + 1) && !self.is(j + 1, "from"))) {
            j += 1;
        }
        let mut names = Vec::new();
        if self.kind(j) == Some(Kind::Str) {
            self.edge(j, names, "import");
            return self.scan(j, false) + 1;
        }
        if self.ident(j) && !self.is(j, "from") || (self.is(j, "from") && self.is(j + 1, "from")) {
            names.push(self.s(j).to_string());
            j += 1;
            if self.is(j, ",") {
                j += 1;
            }
        }
        if self.is(j, "*") {
            names.push("*".into());
            j += 3;
        } else if self.is(j, "{") {
            let close = self.close(j);
            names.extend(self.binding_names(j, close));
            j = close + 1;
        }
        if self.is(j, "from") && self.kind(j + 1) == Some(Kind::Str) {
            self.edge(j + 1, names, "import");
            return self.scan(j + 1, false) + 1;
        }
        self.scan(j, false).wrapping_add(1).max(j)
    }

    /// Local names of `{ a, b as c, type d }`: the name after `as`, else the name itself.
    pub(super) fn binding_names(&self, open: usize, close: usize) -> Vec<String> {
        self.split(open + 1, close)
            .into_iter()
            .map(|(a, b)| {
                let as_at = (a..=b).find(|k| self.is(*k, "as") && *k > a);
                let name = match as_at {
                    Some(k) => k + 1,
                    None => b,
                };
                unquote(self.s(name)).to_string()
            })
            .collect()
    }

    pub(super) fn export_from(&mut self, i: usize) -> usize {
        let mut j = i + 1;
        if self.is(j, "type") {
            j += 1;
        }
        let names = if self.is(j, "*") {
            j += 1;
            if self.is(j, "as") {
                j += 2;
            }
            vec!["*".to_string()]
        } else {
            let close = self.close(j);
            let names = self.binding_names(j, close);
            j = close + 1;
            names
        };
        if self.is(j, "from") && self.kind(j + 1) == Some(Kind::Str) {
            self.edge(j + 1, names, "reexport");
            return self.scan(j + 1, false) + 1;
        }
        self.scan(j, false).wrapping_add(1).max(j)
    }

    pub(super) fn class(&mut self, s: usize, i: usize, exported: bool) -> usize {
        let mut j = i + 1;
        let name = (self.ident(j) && !matches!(self.s(j), "extends" | "implements")).then_some(j);
        if name.is_some() {
            j += 1;
        }
        if self.is(j, "<") {
            j = self.angle_close(j) + 1;
        }
        let heritage_start = j;
        while j < self.t.len() && !self.is(j, "{") {
            match self.s(j) {
                "(" | "[" => j = self.close(j),
                "<" => j = self.angle_close(j),
                ";" => break,
                _ => {}
            }
            j += 1;
        }
        if !self.is(j, "{") {
            return j.max(i + 1);
        }
        let close = self.close(j);
        let Some(name) = name else { return close + 1 };
        let class_name = self.s(name).to_string();
        let heritage = if j > heritage_start { format!(" {}", self.text(heritage_start, j - 1)) } else { String::new() };
        let sig = format!("{}class {class_name}{heritage}", if exported { "export " } else { "" });
        self.push((&class_name, class_name.clone()), "class", &sig, (s, close), exported, true);
        self.members(j + 1, close, &class_name, exported);
        close + 1
    }

    pub(super) fn name_start(&self, i: usize) -> bool {
        matches!(self.kind(i), Some(Kind::Ident | Kind::Str | Kind::Num)) || self.is(i, "[")
    }

    pub(super) fn members(&mut self, open: usize, close: usize, class: &str, exported: bool) {
        let mut j = open;
        while j < close {
            if self.is(j, ";") {
                j += 1;
                continue;
            }
            let start = j;
            while self.is(j, "@") {
                j = self.skip_decorator(j);
            }
            let mut mods: Vec<String> = Vec::new();
            while self.ident(j)
                && MEMBER_MODIFIERS.contains(&self.s(j))
                && !matches!(self.s(j + 1), "(" | "=" | ":" | ";" | "?" | "!" | "<" | "," | "}")
            {
                mods.push(self.s(j).to_string());
                j += 1;
            }
            if mods.iter().any(|m| m == "static") && self.is(j, "{") {
                j = self.close(j) + 1;
                continue;
            }
            let accessor = if matches!(self.s(j), "get" | "set") && self.name_start(j + 1) && !self.nl(j + 1) {
                j += 1;
                Some(if self.is(j - 1, "get") { "get " } else { "set " })
            } else {
                None
            };
            if self.is(j, "*") {
                j += 1;
            }
            let name_end = if self.is(j, "[") { self.close(j) } else { j };
            let name = self.text(j, name_end).to_string();
            let mut k = name_end + 1;
            if matches!(self.s(k), "?" | "!") {
                k += 1;
            }
            if !matches!(self.s(k), "(" | "<") || j >= close {
                let end = self.scan(k, false);
                j = if end == usize::MAX || end < k { k.max(start + 1) } else { end + 1 };
                continue;
            }
            if self.is(k, "<") {
                k = self.angle_close(k) + 1;
            }
            let params_close = self.close(k);
            let params = self.params(k, params_close);
            let mut m = params_close + 1;
            let mut ret = None;
            if self.is(m, ":") {
                let end = self.type_end(m + 1, false);
                ret = Some((m + 1, end));
                m = end + 1;
            }
            let end = if self.is(m, "{") {
                self.close(m)
            } else if self.is(m, ";") {
                m
            } else {
                m - 1
            };
            let ret = self.ret(ret);
            let qualified = format!("{class}.{name}");
            if let Some(kind) = accessor {
                let sig = format!("{kind}{class}.{name}(){ret}");
                self.push((&name, qualified), "method", &sig, (start, end), exported, true);
            } else if name == "constructor" {
                let sig = format!("{class}.constructor({params})");
                self.push((&name, qualified), "method", &sig, (start, end), exported, false);
            } else {
                let has = |m: &str| mods.iter().any(|x| x == m);
                let private = has("private");
                let sig = format!(
                    "{}{}{}{class}.{name}({params}){ret}",
                    if private { "private " } else { "" },
                    if has("static") { "static " } else { "" },
                    if has("async") { "async " } else { "" }
                );
                self.push((&name, qualified), "method", &sig, (start, end), exported && !private, true);
            }
            j = end + 1;
        }
    }

    /// The last token of an interface member: a `;` or `,` at depth 0, or a line break after a
    /// complete type.
    pub(super) fn member_end(&self, k: usize, close: usize) -> usize {
        let (mut j, mut angle) = (k, 0usize);
        while j < close {
            if j > k && angle == 0 && self.nl(j) && self.operand_end(j - 1) && !self.continues(j) {
                return j - 1;
            }
            match self.s(j) {
                ";" | "," if angle == 0 => return j,
                "(" | "[" | "{" => j = self.close(j),
                "<" => angle += 1,
                ">" => angle = angle.saturating_sub(1),
                _ => {}
            }
            j += 1;
        }
        close - 1
    }

    pub(super) fn member_name(&self, a: usize, end: usize) -> Option<String> {
        let mut j = a;
        while self.ident(j) && ["readonly", "get", "set"].contains(&self.s(j)) && self.name_start(j + 1) && j < end {
            j += 1;
        }
        match self.s(j) {
            "(" | "<" => None,
            "new" if matches!(self.s(j + 1), "(" | "<") => None,
            "[" => {
                let close = self.close(j);
                // `[key: T]` is an index signature, which has no name.
                (!(self.ident(j + 1) && self.is(j + 2, ":"))).then(|| self.text(j, close).to_string())
            }
            _ => matches!(self.kind(j), Some(Kind::Ident | Kind::Str | Kind::Num)).then(|| self.s(j).to_string()),
        }
    }

    pub(super) fn interface(&mut self, s: usize, i: usize, exported: bool) -> usize {
        let name = self.s(i + 1).to_string();
        let mut j = i + 2;
        while j < self.t.len() && !self.is(j, "{") {
            match self.s(j) {
                "(" | "[" => j = self.close(j),
                "<" => j = self.angle_close(j),
                ";" => return j + 1,
                _ => {}
            }
            j += 1;
        }
        let close = self.close(j);
        let (mut k, mut count, mut names) = (j + 1, 0usize, Vec::new());
        while k < close {
            if matches!(self.s(k), ";" | ",") {
                k += 1;
                continue;
            }
            let end = self.member_end(k, close);
            count += 1;
            if count <= 6
                && let Some(n) = self.member_name(k, end)
            {
                names.push(n);
            }
            k = end + 1;
        }
        let suffix =
            if names.is_empty() { String::new() } else { format!(" {{ {}{} }}", names.join(", "), if count > 6 { ", ..." } else { "" }) };
        let sig = format!("{}interface {name}{suffix}", if exported { "export " } else { "" });
        self.push((&name, name.clone()), "interface", &sig, (s, close), exported, true);
        close + 1
    }

    pub(super) fn type_alias(&mut self, s: usize, i: usize, exported: bool) -> usize {
        let name = self.s(i + 1).to_string();
        let mut j = i + 2;
        if self.is(j, "<") {
            j = self.angle_close(j) + 1;
        }
        if !self.is(j, "=") {
            return self.scan(j, false).wrapping_add(1).max(j);
        }
        let end = self.type_end(j + 1, false);
        let ty = self.text(j + 1, end).to_string();
        let last = if self.is(end + 1, ";") { end + 1 } else { end };
        let sig = format!("{}type {name} = {ty}", if exported { "export " } else { "" });
        self.push((&name, name.clone()), "type", &sig, (s, last), exported, true);
        last + 1
    }

    pub(super) fn enumeration(&mut self, s: usize, i: usize, exported: bool) -> usize {
        let name = self.s(i + 1).to_string();
        if !self.ident(i + 1) || !self.is(i + 2, "{") {
            return self.scan(i, false).wrapping_add(1).max(i + 1);
        }
        let close = self.close(i + 2);
        let members = self.split(i + 3, close);
        let shown: Vec<&str> =
            members.iter().take(6).map(|(a, _)| if self.is(*a, "[") { self.text(*a, self.close(*a)) } else { self.s(*a) }).collect();
        let more = if members.len() > 6 { ", ..." } else { "" };
        let sig = format!("{}enum {name} {{ {}{more} }}", if exported { "export " } else { "" }, shown.join(", "));
        self.push((&name, name.clone()), "enum", &sig, (s, close), exported, true);
        close + 1
    }

    pub(super) fn namespace(&mut self, s: usize, i: usize, exported: bool) -> usize {
        let name = self.s(i + 1).to_string();
        let mut j = i + 2;
        while self.is(j, ".") && self.ident(j + 1) {
            j += 2;
        }
        let end = if self.is(j, "{") { self.close(j) } else { self.scan(j, false) };
        let sig = format!("{}namespace {name}", if exported { "export " } else { "" });
        self.push((&name, name.clone()), "namespace", &sig, (s, end), exported, true);
        end.wrapping_add(1).max(i + 2)
    }

    pub(super) fn variables(&mut self, s: usize, i: usize, exported: bool) -> usize {
        struct Decl {
            name: Option<usize>,
            ty: Option<(usize, usize)>,
            init: Option<(usize, usize)>,
        }
        let mut decls = Vec::new();
        let mut j = i + 1;
        loop {
            let name = self.ident(j).then_some(j);
            j = if matches!(self.s(j), "{" | "[") { self.close(j) + 1 } else { j + 1 };
            if self.is(j, "!") {
                j += 1;
            }
            let mut ty = None;
            if self.is(j, ":") {
                let end = self.type_end(j + 1, false);
                ty = Some((j + 1, end));
                j = end + 1;
            }
            let mut init = None;
            if self.is(j, "=") {
                // A function initialiser ends where the function does: its return type may hold
                // commas (`Record<string, string>`) that a plain scan would split at.
                let ends_here =
                    |k: usize| k >= self.t.len() || matches!(self.s(k), "," | ";" | ")" | "]" | "}") || (self.nl(k) && !self.continues(k));
                let end = match self.func_at(j + 1, true).filter(|f| ends_here(f.end + 1)) {
                    Some(f) => f.end,
                    None => self.scan(j + 1, true),
                };
                if end != usize::MAX && end > j {
                    let end = if self.is(end, ";") { end - 1 } else { end };
                    init = Some((j + 1, end));
                    j = end + 1;
                }
            }
            decls.push(Decl { name, ty, init });
            if self.is(j, ",") {
                j += 1;
                continue;
            }
            break;
        }
        let last = if self.is(j, ";") { j } else { j - 1 };
        for d in decls {
            if let Some((a, b)) = d.init
                && self.is(a, "require")
                && self.is(a + 1, "(")
                && self.kind(a + 2) == Some(Kind::Str)
                && self.is(a + 3, ")")
                && b == a + 3
            {
                let names = d.name.map(|n| vec![self.s(n).to_string()]).unwrap_or_default();
                self.edge(a + 2, names, "require");
            }
            let Some(name) = d.name else { continue };
            let var = self.s(name).to_string();
            let func = d.init.and_then(|(a, b)| self.func_at(a, true).filter(|f| f.end == b));
            if !exported && func.is_none() && !constant_name(&var) {
                continue;
            }
            let export = if exported { "export " } else { "" };
            let (kind, sig) = match &func {
                Some(f) => (
                    "function",
                    format!(
                        "{export}const {var} = {}({}){} => ...",
                        if f.is_async { "async " } else { "" },
                        self.func_params(f),
                        self.ret(f.ret)
                    ),
                ),
                None => {
                    let ty = d.ty.map(|(a, b)| format!(": {}", self.text(a, b))).unwrap_or_default();
                    let init = d.init.map(|(a, b)| format!(" = {}", compact(self.text(a, b), 50))).unwrap_or_default();
                    ("const", format!("{export}const {var}{ty}{init}"))
                }
            };
            self.push((&var, var.clone()), kind, &sig, (s, last), exported, true);
        }
        last.wrapping_add(1).max(i + 1)
    }

    /// An expression statement `[s, last]`: a function assigned to a member, or an IIFE whose
    /// body declares functions, classes and member assignments.
    pub(super) fn expression(&mut self, s: usize, last: usize, inner: bool) {
        let end = if self.is(last, ";") { last.saturating_sub(1) } else { last };
        let mut j = s;
        while j <= end {
            match self.s(j) {
                "(" | "[" | "{" => j = self.close(j),
                "=" if j > s => {
                    if let Some(f) = self.func_at(j + 1, false).filter(|f| f.end == end) {
                        let lhs = self.text(s, j - 1).trim().to_string();
                        let short = lhs.rsplit('.').next().unwrap_or(&lhs).to_string();
                        let qualified = match lhs.split_once(".prototype.") {
                            Some((owner, rest))
                                if !owner.is_empty() && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$') =>
                            {
                                format!("{owner}.{rest}")
                            }
                            _ => lhs.clone(),
                        };
                        let sig = format!("{qualified}({})", self.func_params(&f));
                        self.push((&short, qualified), "method", &sig, (s, last), false, true);
                    }
                    return;
                }
                _ => {}
            }
            j += 1;
        }
        if inner || !self.is(s, "(") {
            return;
        }
        let paren = self.close(s);
        let Some(f) = self.func_at(s + 1, false).filter(|f| f.end + 1 == paren) else { return };
        if !self.is(f.end, "}") || !self.is(paren + 1, "(") || self.close(paren + 1) != end {
            return;
        }
        let open = (s + 1..f.end).rev().find(|k| self.close(*k) == f.end && self.is(*k, "{"));
        if let Some(open) = open {
            self.statements(open + 1, f.end, true);
        }
    }
}
