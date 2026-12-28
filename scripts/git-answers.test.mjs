// What the kernel may conclude from Git (docs/kernel-contract/README.md): every "is / is not / has / has not"
// comes from what a Git that exited with 0 printed. An exit code, silence or an error text is no answer.
//
// The questions live in crates/kernel/src/worktree_answers.rs, where the compiler keeps the rest out: the
// fields of a raw result are private there. This guard reads the source for what the compiler cannot see.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '../crates/kernel/src');
const MODULE = ['worktree.rs', 'worktree_answers.rs'];
/** Compiled for tests only, though their names do not say so. */
const TEST_ONLY = ['orchestrator/git_run_before.rs', 'process/pretend.rs'];

/** Git commands whose exit code is the answer, each with the words that make it one. */
const FORBIDDEN = [
  ['merge-base', '--is-ancestor'], ['diff', '--quiet'], ['diff', '--exit-code'], ['show-ref'], ['symbolic-ref'],
  ['rev-parse', '-q'], ['rev-parse', '--quiet'], ['ls-files', '--error-unmatch'], ['check-ignore'], ['cat-file', '-e'],
  ['config', '--get', '!--default'], ['config', '--get-all'], ['config', '--get-regexp'], ['ls-remote', '--exit-code'],
  ['diff-index', '--quiet'], ['diff-files', '--quiet'], ['rev-parse', 'MERGE_HEAD'],
];

/** Commands started outside of the module. They do something; none is a question. */
const ACTIONS = [
  { file: 'orchestrator/git_run.rs', has: 'worktree::git_limited(', why: '`act`: add, commit, merge, worktree add and remove; its error is "not done", and what is there then is asked anew' },
  { file: 'orchestrator/git_run.rs', has: 'worktree::delete_branch(', why: 'deletes the candidate branch only while it is at the expected commit' },
  { file: 'orchestrator/receipt.rs', has: 'worktree::git(', why: '`add -N`: names a new file to Git; one it did not take is still told as added' },
  { file: 'worktree_removing.rs', has: 'worktree::git(', why: 'takes a registration away; whether it is gone is looked at on the disk' },
  { file: 'worktree_leftovers.rs', has: 'worktree::git_with_env(', why: 'what would be lost with a leftover: anything but 0 and no complaint is told as "could not be told"' },
  { file: 'worktree_leftovers.rs', has: 'worktree::git_fed(', why: 'as above, for commands with input' },
  { file: 'local/mirror.rs', has: 'worktree::git_with_env(', why: 'the one door to the program\'s own copy: every end but exit 0 is an error, tested with every end' },
  { file: 'local/mirror.rs', has: '.printed()', why: 'as above' },
  { file: 'local/mirror/out.rs', has: 'worktree::git_fed(', why: 'the same door for commands with input' },
  { file: 'local/mirror/out.rs', has: '.printed()', why: 'as above' },
  { file: 'local/unmerged.rs', has: 'worktree::git_fed(', why: 'what a copy has that is nowhere else: anything but 0 and no complaint counts as something and is told as "could not be found out"' },
  { file: 'local/unmerged.rs', has: '.printed_in_peace()', why: 'as above: a complaint beside the answer makes it none' },
  { file: 'local/tidy.rs', has: 'worktree::git_limited(', why: 'packs the objects of a copy; without an answer it is left for the next time' },
  { file: 'orchestrator/coverage.rs', has: 'process::git::spec(', why: 'the bytes of a difference: anything but exit 0 is `None`, and an unread difference never authorizes a merge' },
  { file: 'orchestrator/preflight.rs', has: 'process::git::spec(', why: 'clones the candidate for its dependencies; a failure stops the preparation' },
];

/** Where the module reads an exit code itself; everything else goes through `printed` and `heard`. */
const CODES = [
  { file: 'worktree.rs', has: 'd.code.is_none()', why: 'no exit code: it did not come to its own end' },
  { file: 'worktree.rs', has: 'done.code.filter(', why: 'kept only of a Git that came to its own end' },
  { file: 'worktree.rs', has: 'done.code, done.stderr', why: '`run_setup_commands`: told in a note of the work tree, about a command of the user\'s' },
  { file: 'worktree.rs', has: 'fed && done.ok', why: 'more is needed than the exit code: it was given all of its input' },
  { file: 'worktree.rs', has: 'if !list.ok', why: '`delete_branch`: nothing is deleted, and the caller gets this very end' },
  { file: 'worktree_answers.rs', has: 'if self.ok { Ok(Heard', why: '`heard`: the one place where 0 makes an answer' },
  { file: 'worktree_answers.rs', has: 'out.stdout.len() > most', why: '`patch`: 0, and the text was too long to be kept' },
  { file: 'worktree_answers.rs', has: '!out.stdout.is_empty()', why: '`patch_of`: 0, and the text was cut' },
];

/** Places that go on without an answer. Each says why nothing false is concluded. */
const LOOSE = [
  { file: 'orchestrator/coverage.rs', has: '.sizes(', why: 'the inventory stays unreadable, which never authorizes a merge' },
  { file: 'orchestrator/delivery.rs', has: 'Err(GitError::NoAnswer(_)) => return Target::Unknown', why: '"not known" is what is shown' },
  { file: 'orchestrator/delivery.rs', has: 'Err(_) => return Target::Unknown', why: '`holds` has no other error than no answer, and "not known" is what is shown' },
  { file: 'orchestrator/git_landing.rs', has: 'paths_now(answers', why: 'only a remark beside "merged": without an answer it is left out, and nothing is said in its place' },
  { file: 'orchestrator/git_landing.rs', has: 'Err(_) => None', why: '`edited: None` is told as "could not be looked at"' },
  { file: 'orchestrator/git_landing.rs', has: 'Err(NoAnswer { .. })', why: 'the merge is known to be in; that the branch could not be looked at is said beside it' },
  { file: 'orchestrator/receipt.rs', has: 'collect_files(', why: 'the silence is kept beside the empty list and fails the work' },
  { file: 'orchestrator/recovery.rs', has: '旧工作树不可核对', why: 'the row stays blocked and says that it could not be looked at' },
  { file: 'local/work.rs', has: '这个文件夹正在导入', why: 'the turn was waited for too long, nothing was asked; the planning says that it goes on with the copy as it is' },
  { file: 'worktree_answers.rs', has: 'Ok(_) | Err(_) => String::new()', why: '`no`: without an answer every complaint counts, and the "no" is none' },
  { file: 'worktree.rs', has: '.exclude_file(', why: 'without the ignore rule the shared folders are listed, and left out by name' },
];

// ---- reading Rust ----

function sources(dir = ROOT, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) { if (entry.name !== 'tests') sources(full, out); }
    else if (entry.name.endsWith('.rs')) out.push(path.relative(ROOT, full).replaceAll('\\', '/'));
  }
  return out;
}

/** The text with comments blanked and, with `strings`, the insides of strings too. Same length, same lines. */
export function blank(text, strings) {
  const token = /\/\/[^\n]*|\/\*[\s\S]*?\*\/|r(#+)"[\s\S]*?"\1|r"[^"]*"|"(?:\\[\s\S]|[^"\\])*"|'(?:\\(?:[^u]|u\{[^}]*\})|[^'\\\n])'/g;
  const gone = s => s.replace(/[^\n]/g, ' ');
  return text.replace(token, s => {
    if (s.startsWith('/')) return gone(s);
    if (!strings && !s.startsWith("'")) return s;
    return s[0] === "'" ? "' '".padEnd(s.length) : '"' + gone(s.slice(1, -1)) + '"';
  });
}

/** The end of the block that opens at or after `from`. */
function close(code, from) {
  let depth = 0;
  for (let i = code.indexOf('{', from); i >= 0 && i < code.length; i++) {
    if (code[i] === '{') depth++;
    else if (code[i] === '}' && --depth === 0) return i + 1;
  }
  return code.length;
}

/** Without what is compiled for tests only. */
function production(text) {
  let code = blank(text, true);
  let kept = text;
  const wipe = (from, to) => {
    const gap = kept.slice(from, to).replace(/[^\n]/g, ' ');
    kept = kept.slice(0, from) + gap + kept.slice(to);
    code = code.slice(0, from) + gap + code.slice(to);
  };
  for (const m of [...code.matchAll(/#\[(?:cfg\(test\)|(?:tokio::)?test[^\]]*)\]/g)]) {
    const rest = code.slice(m.index);
    // A field ends with its comma; what comes after it is the program's.
    const field = rest.slice(m[0].length).match(/^\s*(?:pub(?:\([^)]*\))?\s+)?\w+\s*:(?!:)[^,{};]*,/);
    if (field) { wipe(m.index, m.index + m[0].length + field[0].length); continue; }
    const block = rest.search(/[{;]/);
    if (block >= 0) wipe(m.index, rest[block] === ';' ? m.index + block + 1 : close(code, m.index + m[0].length));
  }
  return kept;
}

function functions(code) {
  return [...code.matchAll(/\bfn\s+(\w+)/g)].map(m => {
    const open = code.slice(m.index).search(/[{;]/);
    return { name: m[1], from: m.index, head: code.slice(m.index, m.index + open), to: close(code, m.index) };
  });
}

/** The statement around `at`: from the last `;`, `{` or `}` before it to the `;` after it or the end of its block. */
function statement(code, at) {
  let from = at;
  while (from > 0 && !';{}'.includes(code[from - 1])) from--;
  let depth = 0, to = at;
  for (; to < code.length; to++) {
    if (depth === 0 && (code[to] === ';' || code[to] === '{')) break;
    if ('([{'.includes(code[to])) depth++;
    else if (')]}'.includes(code[to]) && --depth < 0) break;
  }
  return code.slice(from, to);
}

/** Behind the bracket that was opened right before `from`. */
function closing(code, from) {
  let depth = 1, i = from;
  for (; i < code.length && depth; i++) depth += '([{'.includes(code[i]) ? 1 : ')]}'.includes(code[i]) ? -1 : 0;
  return i;
}

/** The end of what an arm of a `match` does. */
function armEnd(code, from) {
  let depth = 0, i = from;
  for (; i < code.length; i++) {
    if (depth === 0 && code[i] === ',') break;
    if ('([{'.includes(code[i])) depth++;
    else if (')]}'.includes(code[i]) && --depth < 0) break;
    else if (depth === 0 && code[i] === '}' && /^\s*\{/.test(code.slice(from))) return i + 1;
  }
  return i;
}

const line = (code, at) => code.slice(0, at).split('\n').length;
const allowed = (list, file, code, at) => {
  const text = code.split('\n').slice(line(code, at) - 1, line(code, at) + 1).join(' ').replace(/\s+/g, ' ');
  const entry = list.find(e => e.file === file && text.includes(e.has));
  if (entry) entry.used = true;
  return entry;
};

// ---- the rules ----

/** Rule 1, everywhere: no command whose exit code is the answer. */
export function forbiddenCommands(file, text) {
  const code = blank(text, false);
  return [...code.matchAll(/\[[^[\]]*\]/g)].flatMap(m => {
    const words = [...m[0].matchAll(/"((?:\\.|[^"\\])*)"/g)].flatMap(w => w[1].split(' '));
    return FORBIDDEN.filter(f => f.every(w => (w[0] === '!' ? !words.includes(w.slice(1)) : words.includes(w))))
      .map(f => `${file}:${line(code, m.index)}: the exit code is the answer: git ${f.join(' ')}`);
  });
}

/** Rule 2, outside of the module: Git is only started to do something. */
export function questionsOutside(file, text) {
  if (MODULE.includes(file)) return [];
  const code = blank(text, false);
  const found = /\b(?:worktree::(?:git|git_limited|git_with_env|git_fed|delete_branch)|process::git::spec)\(|\.(?:printed|printed_in_peace|unanswered)\(\)/g;
  return [...code.matchAll(found)].filter(m => !allowed(ACTIONS, file, code, m.index))
    .map(m => `${file}:${line(code, m.index)}: git is asked outside of worktree_answers.rs: ${m[0]}`);
}

/** Rule 2b, everywhere: the name of the program is in one file, so nothing else can start it. */
export function programNamed(file, text) {
  if (file === 'process/git.rs') return [];
  const code = blank(text, false);
  return [...code.matchAll(/\bnew\(\s*(?:"|r#*")(?:[^"\n]*[\\/])?git(?:\.exe)?"|\b(?:let|const|static)\s+[^=;]*=\s*"git(?:\.exe)?"/g)]
    .map(m => `${file}:${line(code, m.index)}: git is started outside of process/git.rs: ${m[0]}`);
}

/** Rule 2c, inside of the module: an exit code, or that it was 0, is read in few places, and never judged elsewhere. */
export function codesRead(file, text) {
  if (!MODULE.includes(file)) return [];
  const code = blank(text, true);
  const found = /\.code\b|\.ok\b(?!\s*\()|\bGit\s*\{[^{}]*\bcode\b(?!\s*:)[^{}]*\}\s*=/g;
  return [...code.matchAll(found)].filter(m => !allowed(CODES, file, text, m.index))
    .map(m => `${file}:${line(code, m.index)}: how a Git ended is read: ${m[0]}`);
}

/** Functions whose error may be "no answer". */
export function answering(files) {
  const names = new Set();
  for (const [file, text] of files) {
    // `R` is the result of the Git files; elsewhere the letter is a type of its own.
    const said = /^orchestrator\/git_/.test(file) ? /\bR</ : /\bSaid</;
    for (const f of functions(blank(text, true))) {
      if (said.test(f.head.split('->').pop()) || /->[\s\S]*(?:GitError|NoAnswer|WorktreeError|MirrorError|Unseen)/.test(f.head)) names.add(f.name);
    }
  }
  // Asks the disk.
  names.delete('realpath');
  return names;
}

/** Rule 3, everywhere: no answer is not turned into a value. */
export function silenceTaken(file, text, names) {
  const code = blank(text, true);
  const out = [];
  const call = new RegExp(`\\b(?:${[...names].join('|')})\\s*\\(`, 'g');
  const swallow = /\.(?:ok|is_ok|is_err|unwrap_or_default)\(\)|\.(?:is_ok_and|is_err_and|unwrap_or|unwrap_or_else|map_or|map_or_else|or_else)\(|\blet Ok\(|\blet Err\(\s*_|\bmatches!\s*\(|\.await\s*[=!]=/;
  // The same of the name an answer was given.
  const later = name => new RegExp(
    `(?<![\\w.])${name}\\s*(?:\\.as_ref\\(\\)\\s*|\\.clone\\(\\)\\s*)?(?:\\.(?:ok|is_ok|is_err|unwrap_or_default)\\(\\)|\\.(?:is_ok_and|is_err_and|unwrap_or|unwrap_or_else|map_or|map_or_else|or_else)\\(|[=!]=)`
    + `|\\blet (?:Ok\\(|Err\\(\\s*_)[^=]*=\\s*&?${name}\\b|\\bmatches!\\s*\\(\\s*&?${name}\\b|[=!]=\\s*&?${name}\\b`, 'g');
  const seen = new Set();
  const report = (at, what) => {
    if (seen.has(line(code, at)) || allowed(LOOSE, file, text, at)) return;
    seen.add(line(code, at));
    out.push(`${file}:${line(code, at)}: no answer is taken for one: ${what}`);
  };
  for (const f of functions(code)) {
    const body = code.slice(f.from + f.head.length, f.to);
    const asks = [...body.matchAll(call)].filter(m => !/\bfn\s+$/.test(body.slice(0, m.index)));
    if (!asks.length) continue;
    const start = f.from + f.head.length;
    for (const m of asks) {
      // Handed on by `?`, as it is meant to be.
      const after = body.slice(closing(body, m.index + m[0].length));
      if (/^\s*\.await\s*\?/.test(after)) continue;
      const said = statement(code, start + m.index);
      const taken = said.match(swallow);
      // `contains` and `head` are also names of what is no question: that one is not awaited.
      if (taken && (/^\s*\.await/.test(after) || /\basync\b/.test(said))) report(start + m.index, `${m[0]}…) ${taken[0]}`);
    }
    // Given a name with its silence still in it: what is then asked of the name.
    for (const m of asks) {
      const end = closing(body, m.index + m[0].length);
      const name = /^\s*\.await\s*;/.test(body.slice(end)) && statement(code, start + m.index).match(/\blet\s+(?:mut\s+)?(\w+)[^=]*=/)?.[1];
      if (!name) continue;
      // Until the name is given to something else.
      const rest = body.slice(end).split(new RegExp(`\\blet\\s+(?:mut\\s+)?${name}\\b`))[0];
      for (const use of rest.matchAll(later(name))) report(start + end + use.index, `${m[0]}…), then ${use[0]}`);
    }
    // A `match` over the answer, or over the name it was given.
    const given = asks.map(m => statement(code, start + m.index).match(/\blet\s+(?:mut\s+)?(\w+)[^=]*=/)?.[1]).filter(Boolean);
    const over = new RegExp(`\\b(?:(?:${[...names].join('|')})\\s*\\(|(?:${['-', ...given].join('|')})\\b)`);
    for (const m of body.matchAll(/\bmatch\b/g)) {
      const open = m.index + statement(body.slice(m.index), 0).length;
      if (!over.test(body.slice(m.index, open))) continue;
      const block = body.slice(open, close(body, open));
      const asked = body.slice(m.index, open).replace(/\s+/g, ' ');
      for (const arm of block.matchAll(/\bErr\(((?:[^()]|\([^()]*\))*)\)[\s)]*((?:\s*if\b(?:(?!=>)[\s\S])*)?)\s*=>/g)) {
        // It has a name, and somebody looks at it: in the condition of the arm, in what the arm does, or in a text there.
        const from = arm.index + arm[0].length;
        const does = arm[2] + block.slice(from, armEnd(block, from)) + text.slice(start + open + from, start + open + armEnd(block, from));
        // Another error by its own name, which is no silence.
        if (/^\w+(?:::\w+)+/.test(arm[1]) && !/NoAnswer/.test(arm[1])) continue;
        const names = arm[1].match(/(?<![\w:])[a-z]\w*(?!\s*:)/g) ?? [];
        if (names.length && names.every(n => new RegExp(`\\b${n}\\b`).test(does))) continue;
        report(start + open + arm.index, `${asked}… Err(${arm[1]})`);
      }
    }
  }
  return out;
}

const files = sources().filter(f => !/(?:_tests?|\/tests|^tests)\.rs$/.test(f) && !TEST_ONLY.includes(f))
  .map(f => [f, production(readFileSync(path.join(ROOT, f), 'utf8').replaceAll('\r\n', '\n'))]);
const touchesGit = files.filter(([, text]) => /worktree::|git_run|GitError|NoAnswer|MirrorError|process::git/.test(text));

test('no Git command whose exit code is the answer', () => {
  assert.ok(files.length > 100, 'the kernel source was not found');
  assert.deepEqual(files.flatMap(([f, t]) => forbiddenCommands(f, t)), []);
});

test('Git is asked in one place only', () => {
  assert.deepEqual(files.flatMap(([f, t]) => questionsOutside(f, t)), []);
  assert.deepEqual(files.flatMap(([f, t]) => programNamed(f, t)), []);
  assert.deepEqual(files.flatMap(([f, t]) => codesRead(f, t)), []);
  assert.deepEqual([...ACTIONS, ...CODES].filter(e => !e.used || !e.why).map(e => `${e.file}: ${e.has}`), [], 'entries that name nothing any more, or no reason');
});

test('no answer is never taken for one', () => {
  const names = answering(files);
  assert.ok(names.size > 40, [...names].join(' '));
  assert.deepEqual(touchesGit.flatMap(([f, t]) => silenceTaken(f, t, names)), []);
  assert.deepEqual(LOOSE.filter(e => !e.used || !e.why).map(e => `${e.file}: ${e.has}`), [], 'entries that name nothing any more, or no reason');
});

test('the guard sees what it is there for', () => {
  const asks = 'pub async fn holds() -> Said<bool> { x }\n';
  const outside = body => silenceTaken('orchestrator/delivery.rs', `async fn x(a: &Answers) -> bool { ${body} }`, new Set(['holds']));
  assert.equal(answering([['worktree_answers.rs', asks]]).has('holds'), true);
  for (const body of [
    'if let Err(_) = holds(a).await { return false; } true',
    'if let Err(_silent) = holds(a).await { return false; } true',
    'let found = holds(a).await; if let Err(_) = found { return false; } true',
    'let found = holds(a).await; if let Err(_) = &found { return false; } true',
  ]) assert.equal(outside(body).length, 1, body);
  assert.deepEqual(outside('if let Err(why) = holds(a).await { return told(why); } true'), []);
  const inside = body => codesRead('worktree_answers.rs', `async fn x(&self) -> Said<bool> { let out = self.raw(c, &["rev-list", "a"], None).await; ${body} }`);
  for (const body of ['if !out.ok { return Ok(false); } y', 'let went = out.ok; y', 'match out.code { _ => y }']) assert.equal(inside(body).length, 1, body);
  assert.deepEqual(inside('out.heard().ok().map(y)'), []);
});
