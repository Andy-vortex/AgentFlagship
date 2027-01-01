// Which press agrees is judged by two files that need each other (CMD-UI-R6): pressOrigin.ts says that a press was meant for the
// button and how long after the last one it came, secondPress.ts that all of what is agreed to was seen, or asks first. Alone,
// either lets something through: the first a press on what nobody has read, the second any press, wherever it was meant to go.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join, relative } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';

const src = fileURLToPath(new URL('../src/', import.meta.url));
/** Buttons that agree to nothing one could have missed: the file, the button's name in it, and why. */
const ALONE: Record<string, { name: RegExp; why: string }> = {
  'components/ExternalSourcesPanel.tsx': { name: /^`source /, why: 'one line, all of it beside the box, and it can be unticked' },
  'components/RoutingPolicyTab.tsx': { name: /^`routing-(verify|cli-review) /, why: 'one line beside the checkbox, draft-only and can be unticked' },
  'components/WorkspaceCommandsPanel.tsx': { name: / revoke`$/, why: 'it takes a consent away' },
};

/** What is wrong with the uses of the two in this file. */
function wrongUses(file: string, text: string): string[] {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const wrong: string[] = [];
  /** The variables that useSecondPress answered, the functions by their name, and the calls. */
  const seconds = new Set<string>(), functions = new Map<string, ts.Node>(), buttons: ts.CallExpression[] = [], presses: ts.CallExpression[] = [];
  const all = (node: ts.Node, see: (n: ts.Node) => void) => { see(node); node.forEachChild((child) => all(child, see)); };
  const calls = (node: ts.Node, name: string) => ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === name;
  all(source, (node) => {
    if (ts.isImportSpecifier(node) && node.propertyName && /^(useSecondPress|agreesTo|labelAgreesTo)$/.test(node.propertyName.text)) wrong.push('another name for it hides it from this test');
    if (ts.isVariableDeclaration(node) && node.initializer) {
      if (calls(node.initializer, 'useSecondPress')) { if (ts.isIdentifier(node.name)) seconds.add(node.name.text); else wrong.push('keep what useSecondPress answers in one variable'); }
      if (ts.isIdentifier(node.name) && ts.isArrowFunction(node.initializer)) functions.set(node.name.text, node.initializer);
    }
    if (ts.isFunctionDeclaration(node) && node.name) functions.set(node.name.text, node);
    if (calls(node, 'agreesTo') || calls(node, 'labelAgreesTo')) buttons.push(node as ts.CallExpression);
  });
  all(source, (node) => {
    if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression) && node.expression.name.text === 'press'
      && ts.isIdentifier(node.expression.expression) && seconds.has(node.expression.expression.text)) presses.push(node);
  });
  const reached = new Set<ts.Node>();
  for (const button of buttons) {
    const [name, agree] = button.arguments, before = reached.size, alone = ALONE[file];
    const seen = new Set<ts.Node>();
    const follow = (from: ts.Node) => {
      if (seen.has(from)) return;
      seen.add(from);
      all(from, (n) => {
        if (presses.includes(n as ts.CallExpression)) reached.add(n);
        if (ts.isCallExpression(n) && ts.isIdentifier(n.expression)) { const to = functions.get(n.expression.text); if (to) follow(to); }
      });
    };
    if (agree) follow(agree);
    const asks = reached.size > before || presses.some((p) => reached.has(p) && [...seen].some((f) => f.pos <= p.pos && p.end <= f.end));
    if (!asks && !alone?.name.test(name.getText())) wrong.push(`agreesTo without useSecondPress: ${name.getText()}`);
    // How long after the last press this one came is known to agreesTo alone.
    if (asks && !(agree && ts.isArrowFunction(agree) && agree.parameters.length === 1)) wrong.push(`agree does not hand on \`waited\`: ${name.getText()}`);
  }
  for (const press of presses) {
    if (!reached.has(press)) wrong.push('press of useSecondPress outside of agreesTo');
    if (press.arguments[3]?.getText() !== 'waited') wrong.push('press of useSecondPress without the `waited` of agreesTo');
  }
  if (/\buseSecondPress\(/.test(text) && !presses.length) wrong.push('useSecondPress whose press is not called');
  return wrong;
}

const files = readdirSync(src, { recursive: true, encoding: 'utf8' }).filter((f) => /\.tsx?$/.test(f) && !/(pressOrigin|secondPress)\.ts$/.test(f));

test('pressOrigin.ts and secondPress.ts are used together, wherever something may not have been seen', () => {
  const uses = files.map((f) => [relative(src, join(src, f)).replaceAll('\\', '/'), readFileSync(join(src, f), 'utf8')] as const).filter(([, text]) => /greesTo\b|useSecondPress\b/.test(text));
  assert.ok(uses.some(([f]) => f === 'components/WorkspaceCommandsPanel.tsx'), 'the button that allows commands was not found');
  for (const [file, text] of uses) assert.deepEqual(wrongUses(file, text), [], file);
  for (const file of Object.keys(ALONE)) assert.ok(uses.some(([f]) => f === file), `${file} is excepted and uses neither`);
});

test('one without the other is found', () => {
  const button = (agree: string) => `<button {...agreesTo(\`\${id} go\`, ${agree}, (why) => say(why))}>go</button>`;
  const second = 'const second = useSecondPress(all, changed);', press = "second.press(shows, it, unseen > 0, waited) === 'agree'";
  const view = (body: string, jsx: string) => `export const View = () => { ${body} return ${jsx}; };`;
  const good = [
    view(second, button(`(waited) => ${press}`)),
    view(`${second} const approve = (waited: boolean) => ${press};`, button('(waited) => approve(waited)')),
  ];
  for (const text of good) assert.deepEqual(wrongUses('x.tsx', text), []);
  const bad = {
    'agreesTo alone': view('', button('() => send(it)')),
    'labelAgreesTo alone': view('', button('() => send(it)').replace('agreesTo', 'labelAgreesTo')),
    'both there, not for this button': view(second, `<>${button(`(waited) => ${press}`)}${button('() => send(it)')}</>`),
    'useSecondPress alone': view(second, `<button onClick={() => ${press}}>go</button>`),
    'its press also elsewhere': view(second, `<>${button(`(waited) => ${press}`)}<button onClick={() => ${press}}>go</button></>`),
    'its press never called': view(second, '<p>{second.isAsked(shows)}</p>'),
    'a time of its own': view(second, button(`() => ${press.replace('waited', 'true')}`)),
    'under another name': `import { agreesTo as go } from './pressOrigin.ts'; ${view('', '<p />')}`,
  };
  for (const [what, text] of Object.entries(bad)) assert.notDeepEqual(wrongUses('x.tsx', text), [], what);
});

test('each of the two says so at its head', () => {
  for (const [file, other] of [['pressOrigin.ts', 'secondPress.ts'], ['secondPress.ts', 'pressOrigin.ts']]) {
    const head = readFileSync(join(src, 'components', file), 'utf8').split('\nimport ')[0];
    assert.ok(head.includes(`Never without ${other}`), file);
  }
});

test('PRESS2-B registry: all guarded consent components are present and delete/remove/overwrite/import/clear whyNot calls pass matching scene', () => {
  const guardedFiles = new Set(
    files
      .map((f) => [relative(src, join(src, f)).replaceAll('\\', '/'), readFileSync(join(src, f), 'utf8')] as const)
      .filter(([, text]) => /\b(agreesTo|labelAgreesTo)\b/.test(text))
      .map(([f]) => f),
  );
  const registered = [
    'components/SettingsModal.tsx',
    'components/LocalFolderDialog.tsx',
    'components/PlanApproval.tsx',
    'components/DeliveryBoard.tsx',
    'components/RoutingPolicyTab.tsx',
    'components/org/PresetConfirm.tsx',
    'components/org/OrgTransfer.tsx',
    'components/org/OrgSettingsTab.tsx',
    'components/org/PositionEditor.tsx',
    'components/org/EnforceDialog.tsx',
    'components/schedule/ScheduleConfirm.tsx',
    'components/schedule/HeldTurnCard.tsx',
    'components/PluginPanel.tsx',
    'components/CliInstallButton.tsx',
    'components/UndoDeleteToast.tsx',
    'components/HistoryDrawer.tsx',
    'components/DispatchLogsTab.tsx',
    'components/LocalRelaysTab.tsx',
    'components/world/MemberProfilePanel.tsx',
    'components/WorkspaceCommandsPanel.tsx',
    'components/ExternalSourcesPanel.tsx',
    'components/WorktreeLeftoverStrikeOutBox.tsx',
    'components/WorktreeLeftoverInspectBox.tsx',
    'components/ConflictDecide.tsx',
    'components/RecoveryPanel.tsx',
  ];
  for (const required of registered) {
    assert.ok(guardedFiles.has(required), `expected guarded component missing: ${required}`);
  }
  const registeredSet = new Set(registered);
  for (const found of guardedFiles) {
    assert.ok(registeredSet.has(found), `unregistered guarded component: ${found}`);
  }

  // Zero-outside-list check: every whyNot call for delete/remove/overwrite/import/clear must pass its explicit scene.
  const sceneByNot: Array<[RegExp, string]> = [
    [/没有删除/, "'delete'"],
    [/没有移除/, "'remove'"],
    [/没有覆盖/, "'overwrite'"],
    [/没有清空/, "'clear'"],
    [/没有导入/, "'import'"],
    [/没有划掉/, "'strike'"],
  ];
  for (const f of files) {
    const rel = relative(src, join(src, f)).replaceAll('\\', '/');
    const text = readFileSync(join(src, f), 'utf8');
    if (!/\bwhyNot\(/.test(text)) continue;
    const source = ts.createSourceFile(rel, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    const visit = (node: ts.Node) => {
      if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'whyNot') {
        const notArg = node.arguments[1]?.getText(source) ?? '';
        const sceneArg = node.arguments[4]?.getText(source) ?? '';
        for (const [pat, expectedScene] of sceneByNot) {
          if (pat.test(notArg)) {
            assert.equal(sceneArg, expectedScene, `${rel}: whyNot(${notArg}) must pass scene ${expectedScene}, got ${sceneArg || '(default)'}`);
            assert.doesNotMatch(notArg, /同意|允许/, `${rel}: destructive whyNot must not say 同意/允许`);
          }
        }
      }
      node.forEachChild(visit);
    };
    visit(source);
  }
});
