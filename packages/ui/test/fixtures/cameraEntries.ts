// Reads the source for every place that moves the camera by what it looks at. Nobody keeps a list of them: from `watching` of
// useCameraOrder this goes back to every state it is made of, through hooks, stores, panels and what they pass on, and from there
// to every place that sets one. What is set where it is pressed has to call `lookAt` (hooks/useCameraOrders.ts) there.
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';

const SRC = fileURLToPath(new URL('../../src/', import.meta.url));
const EFFECT = /^use(Layout|Insertion)?Effect$/;
const paths = (dir: string): string[] => readdirSync(dir, { withFileTypes: true }).flatMap(e => (e.isDirectory() ? paths(join(dir, e.name)) : /\.tsx?$/.test(e.name) ? [join(dir, e.name)] : []));

type Fn = ts.ArrowFunction | ts.FunctionExpression | ts.FunctionDeclaration | ts.MethodDeclaration;
const isFn = (n: ts.Node): n is Fn => ts.isArrowFunction(n) || ts.isFunctionExpression(n) || ts.isFunctionDeclaration(n) || ts.isMethodDeclaration(n);
const each = (node: ts.Node, see: (n: ts.Node) => void) => { see(node); ts.forEachChild(node, c => each(c, see)); };
const calls = (n: ts.Node | undefined): string => (n && ts.isCallExpression(n) ? (ts.isPropertyAccessExpression(n.expression) ? n.expression.name.text : ts.isIdentifier(n.expression) ? n.expression.text : '') : '');

export interface Entries {
  /** Every place found that sets something the camera goes by, as `file:line text`. */
  all: string[];
  /** Those among them that take no number. */
  without: string[];
  /** The states it goes by. */
  states: string[];
  /** Those of `still` that were met. */
  met: string[];
}

/** `edit` changes a file before it is read. `still`: what not to follow, since nobody presses that: each by its file and by what it is declared in there, `file in.what.name`. */
export function cameraEntries(still: readonly string[], edit: (file: string, text: string) => string = (_, text) => text): Entries {
  const options: ts.CompilerOptions = { target: ts.ScriptTarget.ESNext, module: ts.ModuleKind.ESNext, moduleResolution: ts.ModuleResolutionKind.Bundler, jsx: ts.JsxEmit.ReactJSX, allowImportingTsExtensions: true, noEmit: true, types: [], strict: true, skipLibCheck: true };
  const host = ts.createCompilerHost(options);
  const outside = host.getSourceFile.bind(host);
  const own = (file: string) => relative(SRC, file).replaceAll('\\', '/');
  const inSrc = (file: string) => !own(file).startsWith('..');
  host.getSourceFile = (file, target) => (inSrc(file) ? ts.createSourceFile(file, edit(own(file), readFileSync(file, 'utf8')), target, true) : outside(file, target));
  const program = ts.createProgram(paths(SRC), options, host);
  const checker = program.getTypeChecker();
  const files = program.getSourceFiles().filter(f => inSrc(f.fileName));

  const symbolOf = (n: ts.Node): ts.Symbol | undefined => {
    const s = ts.isShorthandPropertyAssignment(n.parent) ? checker.getShorthandAssignmentValueSymbol(n.parent) : checker.getSymbolAtLocation(n);
    return s && s.flags & ts.SymbolFlags.Alias ? checker.getAliasedSymbol(s) : s;
  };
  /** The same thing for a prop, a field and what it is taken apart into. */
  const field = (s: ts.Symbol | undefined): ts.Declaration | undefined => s?.valueDeclaration ?? s?.declarations?.[0];
  const propOf = (e: ts.BindingElement): ts.Declaration | undefined => {
    const name = e.propertyName ?? e.name;
    return ts.isObjectBindingPattern(e.parent) && ts.isIdentifier(name) ? field(checker.getTypeAtLocation(e.parent).getProperty(name.text)) : undefined;
  };

  // Where everything is used, set and passed on, once for all.
  const uses = new Map<ts.Declaration, ts.Identifier[]>();
  const passed = new Map<ts.Declaration, ts.Expression[]>();
  const takenApart = new Map<ts.Declaration, ts.BindingElement[]>();
  const written = new Map<ts.Declaration, ts.Expression[]>();
  const push = <T>(map: Map<ts.Declaration, T[]>, key: ts.Declaration | undefined, value: T) => { if (key) map.set(key, [...(map.get(key) ?? []), value]); };
  for (const file of files) {
    each(file, n => {
      if (ts.isIdentifier(n) && !ts.isImportSpecifier(n.parent) && !ts.isExportSpecifier(n.parent)) {
        const d = field(symbolOf(n));
        if (d && (d as ts.NamedDeclaration).name !== n) push(uses, d, n);
      }
      if (ts.isJsxAttribute(n) && n.initializer && ts.isJsxExpression(n.initializer) && n.initializer.expression && ts.isJsxOpeningLikeElement(n.parent.parent)) {
        const type = checker.getTypeAtLocation(n.parent.parent.tagName).getCallSignatures()[0]?.parameters[0];
        const prop = type && checker.getTypeOfSymbolAtLocation(type, n).getProperty(n.name.getText());
        push(passed, field(prop), n.initializer.expression);
      }
      if (ts.isBindingElement(n)) push(takenApart, propOf(n), n);
      if ((ts.isPropertyAssignment(n) || ts.isShorthandPropertyAssignment(n)) && ts.isIdentifier(n.name)) {
        const type = checker.getContextualType(n.parent);
        const { text } = n.name;
        for (const d of new Set((type?.isUnion() ? type.types : type ? [type] : []).map(t => field(t.getProperty(text))))) push(written, d, ts.isPropertyAssignment(n) ? n.initializer : n.name);
      }
    });
  }

  const top = (f: Fn) => ts.isFunctionDeclaration(f) && /^(use)?[A-Z]/.test(f.name?.text ?? '');
  /** What a function is called, through useCallback and the like. */
  const nameOf = (f: Fn): ts.Declaration | null => {
    if (ts.isFunctionDeclaration(f)) return f;
    let p: ts.Node = f.parent;
    while (ts.isCallExpression(p) && /^use(Callback|Memo)$/.test(calls(p))) p = p.parent;
    return ts.isVariableDeclaration(p) && ts.isIdentifier(p.name) ? p : null;
  };
  /** The functions round a place, from the inside out, to the component or hook. */
  const around = (n: ts.Node): Fn[] => {
    const out: Fn[] = [];
    for (let p = n.parent; p; p = p.parent) if (isFn(p)) { out.push(p); if (top(p)) break; }
    return out;
  };

  // What is given to setState from elsewhere, not written out in the call: `const next = { … }; setState(next)`.
  const handedOver = new Map<ts.Declaration, Array<{ call: ts.CallExpression; value: ts.Node }>>();
  for (const file of files) {
    each(file, call => {
      if (!ts.isCallExpression(call) || calls(call) !== 'setState' || !call.arguments[0]) return;
      const param = checker.getResolvedSignature(call)?.parameters[0];
      const taken = param ? checker.getTypeOfSymbolAtLocation(param, call) : undefined;
      const kept = (taken?.isUnion() ? taken.types : taken ? [taken] : []).filter(t => !t.getCallSignatures().length);
      const sets = (name: string, value: ts.Node) => { for (const d of new Set(kept.map(t => field(t.getProperty(name))))) push(handedOver, d, { call, value }); };
      /** `direct`: still in the call itself, where `written` has it. */
      const given = (e: ts.Expression, direct: boolean, seen: ts.Node[]): void => {
        if (seen.includes(e)) return;
        const on = [...seen, e];
        if (ts.isAsExpression(e) && ts.isCallExpression(e.expression)) return unknown(e);
        if (ts.isParenthesizedExpression(e) || ts.isAsExpression(e) || ts.isSatisfiesExpression(e) || ts.isNonNullExpression(e)) return given(e.expression, direct, on);
        if (ts.isConditionalExpression(e)) { given(e.whenTrue, direct, on); given(e.whenFalse, direct, on); return; }
        if (ts.isBinaryExpression(e) && [ts.SyntaxKind.AmpersandAmpersandToken, ts.SyntaxKind.BarBarToken, ts.SyntaxKind.QuestionQuestionToken].includes(e.operatorToken.kind)) { given(e.left, direct, on); given(e.right, direct, on); return; }
        if (e.kind === ts.SyntaxKind.NullKeyword || ts.isLiteralExpression(e)) return;
        if (ts.isObjectLiteralExpression(e)) {
          for (const p of e.properties) {
            if (ts.isSpreadAssignment(p)) given(p.expression, false, on);
            else if (!direct && p.name && (ts.isIdentifier(p.name) || ts.isStringLiteral(p.name))) sets(p.name.text, ts.isPropertyAssignment(p) ? p.initializer : p);
            else if (p.name && ts.isStringLiteral(p.name)) sets(p.name.text, p);
          }
          return;
        }
        if (isFn(e)) {
          if (e.body && !ts.isBlock(e.body)) given(e.body as ts.Expression, direct, on);
          else if (e.body) each(e.body, n => { if (ts.isReturnStatement(n) && n.expression && around(n)[0] === e) given(n.expression, direct, on); });
          return;
        }
        if (ts.isIdentifier(e)) {
          const d = field(symbolOf(e));
          // The state itself, as setState gives it to a function: `...s` keeps what it was.
          if (d && ts.isParameter(d) && isFn(d.parent) && calls(d.parent.parent) === 'setState') return;
          if (d && ts.isFunctionDeclaration(d)) return given(d as unknown as ts.Expression, false, on);
          if (d && ts.isVariableDeclaration(d) && d.initializer) {
            given(d.initializer, false, on);
            for (const u of uses.get(d) ?? []) {
              const p = u.parent;
              if (ts.isBinaryExpression(p) && p.left === u && p.operatorToken.kind === ts.SyntaxKind.EqualsToken) given(p.right, false, on);
              else if (ts.isPropertyAccessExpression(p) && p.expression === u && ts.isBinaryExpression(p.parent) && p.parent.left === p) sets(p.name.text, p.parent.right);
              else if (ts.isElementAccessExpression(p) && p.expression === u && ts.isBinaryExpression(p.parent) && p.parent.left === p) unknown(e);
            }
            return;
          }
        }
        if (ts.isCallExpression(e)) {
          const f = checker.getResolvedSignature(e)?.declaration;
          if (f && isFn(f) && inSrc(f.getSourceFile().fileName) && f.body) return given(f as unknown as ts.Expression, false, on);
        }
        unknown(e);
      };
      /** It cannot be seen what is in it: all that its type says there may be. */
      const unknown = (e: ts.Expression) => {
        const type = checker.getTypeAtLocation(e);
        for (const t of type.isUnion() ? type.types : [type]) for (const p of (t.flags & ts.TypeFlags.Any ? kept : [t]).flatMap(k => k.getProperties())) sets(p.name, e);
      };
      given(call.arguments[0], true, []);
    });
  }

  // ---- What takes a number: `lookAt`, what calls it, and what it is passed on as.
  const numbered = new Set<ts.Declaration>();
  for (const f of files) each(f, n => { if (ts.isPropertySignature(n) && n.name.getText() === 'lookAt' && ts.isInterfaceDeclaration(n.parent) && n.parent.name.text === 'CameraOrders') numbered.add(n); });
  const takes = (body: ts.Node): boolean => {
    let found = false;
    each(body, n => { if (ts.isCallExpression(n)) { const name = ts.isPropertyAccessExpression(n.expression) ? n.expression.name : n.expression; const d = field(symbolOf(name)); if (d && numbered.has(d)) found = true; } });
    return found;
  };
  for (let before = -1; before !== numbered.size;) {
    before = numbered.size;
    for (const d of [...numbered]) {
      for (const e of takenApart.get(d) ?? []) numbered.add(e);
      for (const u of uses.get(d) ?? []) {
        for (const f of around(u)) {
          if (top(f)) break;
          const name = nameOf(f);
          if (name && takes(f)) numbered.add(name);
        }
        // Whoever changes that field of a store is heard at once.
        const heard = around(u).find(f => calls(f.parent) === 'subscribe');
        if (heard) each(heard, n => { if (ts.isPropertyAccessExpression(n)) for (const w of written.get(field(symbolOf(n.name))!) ?? []) for (const f of around(w)) { const name = nameOf(f); if (name) numbered.add(name); } });
      }
    }
    for (const [prop, given] of passed) if (given.some(g => (isFn(g) ? takes(g) : ts.isIdentifier(g) && numbered.has(field(symbolOf(g))!)))) numbered.add(prop);
  }

  // ---- What the camera goes by.
  const all = new Set<string>(), without = new Set<string>(), states = new Set<string>(), met = new Set<string>();
  const followed = new Set<ts.Node>();
  const where = (n: ts.Node) => { const f = n.getSourceFile(); return `${own(f.fileName)}:${f.getLineAndCharacterOfPosition(n.getStart()).line + 1} ${n.getText().replace(/\s+/g, ' ').slice(0, 80)}`; };
  const from = (node: ts.Node | undefined) => { if (node) each(node, n => { if (ts.isIdentifier(n)) state(field(symbolOf(n))); }); };

  /** Where it is declared: another of the same name, in another file, function or type, is another one. */
  const placeOf = (d: ts.Declaration): string => {
    const names = [(d as ts.NamedDeclaration).name?.getText() ?? ''];
    for (let p: ts.Node = d.parent; p && !ts.isSourceFile(p); p = p.parent) {
      if (isFn(p)) names.unshift((nameOf(p) as ts.NamedDeclaration | null)?.name?.getText() ?? '()');
      else if (ts.isInterfaceDeclaration(p) || ts.isTypeAliasDeclaration(p)) names.unshift(p.name.text);
    }
    return `${own(d.getSourceFile().fileName)} ${names.join('.')}`;
  };
  /** Nobody presses it. A second one declared at the same place (in a block of its own) is not excepted with the first. */
  const excepted = new Map<string, ts.Declaration>();
  const isStill = (d: ts.Declaration): boolean => {
    const place = placeOf(d);
    if (!still.includes(place)) return false;
    if (!excepted.has(place)) excepted.set(place, d);
    if (excepted.get(place) !== d) return false;
    met.add(place);
    return true;
  };

  const storeOf = (init: ts.Node): boolean => ts.isCallExpression(init) && (ts.isCallExpression(init.expression) ? storeOf(init.expression) : calls(init) === 'create');

  /** The camera goes by this value. */
  function state(d: ts.Declaration | undefined): void {
    if (!d || followed.has(d)) return;
    followed.add(d);
    if (isStill(d)) return;
    const name = (d as ts.NamedDeclaration).name;
    if (ts.isBindingElement(d) || ts.isVariableDeclaration(d)) {
      let root: ts.Node = d;
      while (ts.isBindingElement(root)) root = root.parent.parent;
      if (ts.isParameter(root)) { if (ts.isBindingElement(d)) state(propOf(d)); return; }
      if (!ts.isVariableDeclaration(root)) return;
      const init = root.initializer;
      // What a store holds comes from the kernel, unless a panel writes a field of it itself: those are followed one by one.
      if (init && storeOf(init)) return;
      if (calls(init) === 'useState') {
        const set = ts.isArrayBindingPattern(root.name) ? root.name.elements[1] : undefined;
        if (set && ts.isBindingElement(set)) { states.add(d.getText()); sink(set); }
      } else if (init && ts.isObjectBindingPattern(root.name) && ts.isBindingElement(d)) { state(propOf(d)); from(init); }
      else if (init) from(init);
      if (ts.isVariableDeclarationList(root.parent) && !(root.parent.flags & ts.NodeFlags.Const) && ts.isSourceFile(root.parent.parent.parent)) {
        for (const u of uses.get(d) ?? []) if (ts.isBinaryExpression(u.parent) && u.parent.left === u && u.parent.operatorToken.kind === ts.SyntaxKind.EqualsToken) { states.add(name!.getText()); site(u.parent, u.parent.right); }
      }
    } else if (ts.isFunctionDeclaration(d)) from(d.body);
    else if (ts.isPropertySignature(d)) {
      for (const given of passed.get(d) ?? []) from(given);
      for (const w of written.get(d) ?? []) {
        let p: ts.Node = w;
        // Straight in what is given to setState, not deep in something kept there.
        for (let fields = 0; p.parent && calls(p) !== 'setState'; p = p.parent) if (((ts.isPropertyAssignment(p) || ts.isShorthandPropertyAssignment(p)) && ++fields > 1) || (ts.isStatement(p) && !ts.isReturnStatement(p) && !ts.isBlock(p))) break;
        if (calls(p) === 'setState') { states.add(d.name.getText()); site(p, w); }
      }
      for (const { call, value } of handedOver.get(d) ?? []) { states.add(d.name.getText()); site(call, value); }
    }
  }
  /** Calling this changes it. */
  function sink(d: ts.Declaration): void {
    if (followed.has(d)) return;
    followed.add(d);
    if (isStill(d)) return;
    for (const e of takenApart.get(d) ?? []) sink(e);
    for (const u of uses.get(d) ?? []) {
      const p = u.parent;
      const call = ts.isCallExpression(p) && p.expression === u ? p : ts.isPropertyAccessExpression(p) && ts.isCallExpression(p.parent) && p.parent.expression === p ? p.parent : null;
      if (call) site(call, ...call.arguments);
      else if (ts.isJsxExpression(p) && ts.isJsxAttribute(p.parent)) {
        const prop = [...passed].find(([, given]) => given.includes(u));
        if (prop) sink(prop[0]); else { all.add(where(p.parent)); without.add(where(p.parent)); }
      } else if (!(ts.isArrayLiteralExpression(p) && /^use/.test(calls(p.parent))) && !ts.isTypeQueryNode(p)) site(u);
    }
  }
  /** Here it changes: either because something else did, which is followed, or because somebody pressed. */
  function site(at: ts.Node, ...values: ts.Node[]): void {
    if (followed.has(at)) return;
    followed.add(at);
    const fns = around(at);
    const reaction = (): boolean => {
      for (const f of fns) {
        if (top(f)) return true;
        if (EFFECT.test(calls(f.parent))) return true;
        // What an effect gives back is done when it is over; whatever else is made in it waits for something of its own.
        let p: ts.Node = f.parent;
        while (ts.isParenthesizedExpression(p)) p = p.parent;
        const over = ts.isReturnStatement(p) || (isFn(p) && p.body === f) || (fns.indexOf(f) < fns.length - 1 && fns.slice(fns.indexOf(f) + 1).some(g => ts.isReturnStatement(g.parent) || isFn(g.parent)) && calls(p) === 'setTimeout');
        if (!over) return false;
      }
      return true;
    };
    if (reaction()) {
      for (const v of values) from(v);
      for (let p = at.parent; p && !(isFn(p) && top(p)); p = p.parent) {
        if (ts.isIfStatement(p)) from(p.expression);
        if (EFFECT.test(calls(p))) from((p as ts.CallExpression).arguments[1]);
      }
      return;
    }
    // What is only handed on to be called there and then (`move(() => …)`) belongs to what is round it.
    for (const f of fns) {
      if (top(f)) break;
      if (takes(f)) { all.add(where(at)); return; }
      const name = nameOf(f);
      if (name) return sink(name);
      if (!ts.isCallExpression(f.parent)) break;
    }
    all.add(where(at));
    without.add(where(at));
  }
  for (const f of files) {
    each(f, n => {
      if (calls(n) === 'useCameraOrder') from((n as ts.CallExpression).arguments[1]);
      // And by whom its canvas is told to look at, whatever `watching` says.
      if (ts.isJsxAttributes(n) && n.properties.some(p => p.name?.getText() === 'cameraOrder')) for (const p of n.properties) if (/^(selectedId|shownId)$/.test(p.name?.getText() ?? '') && ts.isJsxAttribute(p)) from(p.initializer);
    });
  }
  return { all: [...all].sort(), without: [...without].sort(), states: [...states].sort(), met: [...met].sort() };
}
