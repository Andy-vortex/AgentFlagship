import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { TypeSchemas, type JsonSchema } from './type-schema.mts';

/**
 * Generates the WebSocket JSON Schemas (`ws/server-events.schema.json` and
 * `ws/client-messages.schema.json`) from `packages/shared/src/protocol.ts`.
 *
 * HTTP `openapi.yaml` was frozen as a hand-maintained specification when the TypeScript kernel was
 * removed (D1); routes are verified against Rust `CONTRACT_OPERATIONS` in
 * `crates/kernel/src/server.rs` and conformance tests.
 *
 * Run with --write to refresh the committed WebSocket schema files;
 * `scripts/contract/drift.test.mjs` fails while they are stale.
 */

const here = path.dirname(fileURLToPath(import.meta.url));
export const repoRoot = path.resolve(here, '../..');
export const contractDir = path.join(repoRoot, 'docs', 'kernel-contract');
const protocolFile = path.join(repoRoot, 'packages', 'shared', 'src', 'protocol.ts');
const sharedIndexFile = path.join(repoRoot, 'packages', 'shared', 'src', 'index.ts');

export interface Generated {
  files: Record<string, string>;
  serverEvents: string[];
  clientMessages: string[];
  sharedExports: string[];
  /** The object types packages/shared exports, by name: every field, and which of them are always there. */
  sharedShapes: Record<string, FieldShape>;
  opaque: string[];
}

export interface FieldShape {
  fields: string[];
  required: string[];
}

function createProgram(): ts.Program {
  const tsconfigPath = path.join(repoRoot, 'packages', 'shared', 'tsconfig.json');
  const read = ts.readConfigFile(tsconfigPath, ts.sys.readFile);
  if (read.error) throw new Error(ts.flattenDiagnosticMessageText(read.error.messageText, '\n'));
  const parsed = ts.parseJsonConfigFileContent(read.config, ts.sys, path.dirname(tsconfigPath));
  return ts.createProgram([protocolFile, sharedIndexFile], { ...parsed.options, noEmit: true });
}

function sortKeys<T>(record: Record<string, T>): Record<string, T> {
  return Object.fromEntries(Object.entries(record).sort((a, b) => a[0].localeCompare(b[0])));
}

function wsSchemas(p: ts.Program, checker: ts.TypeChecker) {
  const source = p.getSourceFile(protocolFile);
  if (!source) throw new Error('missing protocol.ts: ' + protocolFile);
  const alias = (name: string) => {
    const decl = source.statements.find((s): s is ts.TypeAliasDeclaration => ts.isTypeAliasDeclaration(s) && s.name.text === name);
    if (!decl) throw new Error('missing ' + name + ' in protocol.ts');
    return checker.getTypeAtLocation(decl.name);
  };
  const build = (name: string, title: string) => {
    const schemas = new TypeSchemas(checker, '#/$defs/');
    const union = alias(name);
    const members = union.isUnion() ? union.types : [union];
    const types: string[] = [];
    const variants: Record<string, JsonSchema> = {};
    for (const member of members) {
      const typeProp = member.getProperty('type');
      const literal = typeProp && checker.getTypeOfSymbol(typeProp);
      if (!literal || !literal.isStringLiteral()) throw new Error(name + ' member without a literal type');
      types.push(literal.value);
      variants[literal.value] = schemas.schema(member, name + '.' + literal.value);
    }
    const doc = {
      $schema: 'https://json-schema.org/draft/2020-12/schema',
      title,
      description: 'Generated from ' + name + ' in packages/shared/src/protocol.ts. Do not edit by hand. Prose: docs/kernel-contract/ws.md.',
      oneOf: types.map(t => ({ $ref: '#/$defs/message.' + t })),
      $defs: {
        ...Object.fromEntries(types.map(t => ['message.' + t, variants[t]])),
        ...sortKeys(schemas.defs),
      },
    };
    return { doc, types, opaque: [...schemas.opaque] };
  };
  const server = build('WsServerEvent', 'Kernel to client WebSocket events');
  const client = build('WsClientEvent', 'Client to kernel WebSocket messages');
  return { server: server.doc, client: client.doc, serverTypes: server.types, clientTypes: client.types, opaque: [...server.opaque, ...client.opaque] };
}

/** Field names of every exported object type; unions, arrays and maps have no one list of fields and are left out. */
function fieldShapes(checker: ts.TypeChecker, exported: readonly ts.Symbol[]): Record<string, FieldShape> {
  const shapes: Record<string, FieldShape> = {};
  for (const sym of exported) {
    const target = sym.flags & ts.SymbolFlags.Alias ? checker.getAliasedSymbol(sym) : sym;
    if (!(target.flags & (ts.SymbolFlags.Interface | ts.SymbolFlags.TypeAlias))) continue;
    const type = checker.getDeclaredTypeOfSymbol(target);
    if (!(type.flags & (ts.TypeFlags.Object | ts.TypeFlags.Intersection)) || checker.isArrayType(type) || checker.isTupleType(type)) continue;
    const schemas = new TypeSchemas(checker, '#/$defs/');
    schemas.schema(type, sym.getName());
    const def = schemas.defs[sym.getName()] as { properties?: Record<string, unknown>; required?: string[] } | undefined;
    if (!def?.properties) continue;
    shapes[sym.getName()] = { fields: Object.keys(def.properties).sort(), required: [...(def.required ?? [])].sort() };
  }
  return shapes;
}

export function generate(): Generated {
  const p = createProgram();
  const checker = p.getTypeChecker();
  const ws = wsSchemas(p, checker);
  const sharedSource = p.getSourceFile(sharedIndexFile);
  if (!sharedSource) throw new Error('missing shared index.ts: ' + sharedIndexFile);
  const sharedSym = checker.getSymbolAtLocation(sharedSource);
  if (!sharedSym) throw new Error('missing module symbol for shared index.ts');
  const sharedTypes = checker.getExportsOfModule(sharedSym)
    .filter(sym => {
      const target = sym.flags & ts.SymbolFlags.Alias ? checker.getAliasedSymbol(sym) : sym;
      return Boolean(target.flags & ts.SymbolFlags.Type);
    });
  const files: Record<string, string> = {
    'ws/server-events.schema.json': JSON.stringify(ws.server, null, 2) + '\n',
    'ws/client-messages.schema.json': JSON.stringify(ws.client, null, 2) + '\n',
  };
  return {
    files,
    serverEvents: ws.serverTypes,
    clientMessages: ws.clientTypes,
    sharedExports: sharedTypes.map(sym => sym.getName()).sort(),
    sharedShapes: fieldShapes(checker, sharedTypes),
    opaque: [...ws.opaque].sort(),
  };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const result = generate();
  if (process.argv.includes('--write')) {
    for (const [name, text] of Object.entries(result.files)) {
      const target = path.join(contractDir, name);
      mkdirSync(path.dirname(target), { recursive: true });
      writeFileSync(target, text);
    }
  }
  console.log(JSON.stringify({
    serverEvents: result.serverEvents.length,
    clientMessages: result.clientMessages.length,
    opaque: result.opaque,
  }, null, 2));
}
