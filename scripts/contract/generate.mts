import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { WORLD_ERROR_CODES, WORLD_ROUTES } from '../../packages/shared/src/world.js';
import { TypeSchemas, type JsonSchema } from './type-schema.mjs';
import { toYaml } from './yaml.mjs';

/**
 * Derives the machine-readable kernel contract from the kernel's own source: every route
 * registered in server.ts or in a `register...Routes(app, ...)` module it calls (method, path,
 * query, headers, request body type, each c.json/error-helper status and type) and the WebSocket message unions in the shared protocol. The prose parts of the
 * contract live in docs/kernel-contract/*.md. Run with --write to refresh the committed files;
 * packages/kernel/test/kernel-contract-drift.test.ts fails while they are stale.
 *
 * Operations only the Rust kernel serves cannot be read from server.ts. They are declared in
 * docs/kernel-contract/world-operations.json with types from @agent-office/shared, merged into
 * openapi.yaml and marked `x-kernel: rust-only` (listed in Generated.rustOnly).
 */

const here = path.dirname(fileURLToPath(import.meta.url));
export const repoRoot = path.resolve(here, '../..');
export const kernelDir = path.join(repoRoot, 'packages', 'kernel');
export const contractDir = path.join(repoRoot, 'docs', 'kernel-contract');
const serverFile = path.join(kernelDir, 'src', 'server.ts');
const protocolFile = path.join(repoRoot, 'packages', 'shared', 'src', 'protocol.ts');
const virtualFile = path.join(kernelDir, '__contract_types__.ts');
const worldFile = path.join(contractDir, 'world-operations.json');
const RUST_ONLY = 'rust-only';

const METHODS = new Set(['get', 'post', 'put', 'patch', 'delete']);
/** Helpers called as helper(c, status, message, code) that answer with an ApiErrorResponse. */
const ERROR_HELPERS = new Set(['errorJson', 'fail']);

/** Request bodies the handler passes on as `unknown`; each names the type or validator that reads it. */
const BODY_TYPES: Record<string, string> = {
  'PATCH /api/workbench': "import('@agent-office/shared').WorkbenchAction",
  'POST /api/sessions/{id}/recoveries/{runId}': "import('@agent-office/shared').RecoveryRequest",
  'POST /api/sessions/{id}/plan/{planId}/teams': "import('@agent-office/shared').TeamTemplate",
};
const BODY_SCHEMAS: Record<string, { schema: JsonSchema; source: string }> = {
  'PUT /api/sessions/{id}/draft': {
    source: 'packages/kernel/src/db/workbench.ts (draft)',
    schema: { type: 'object', additionalProperties: false, required: ['revision', 'text', 'attachmentIds'], properties: {
      revision: { type: 'integer', minimum: 0 }, text: { type: 'string', maxLength: 250000 },
      attachmentIds: { type: 'array', maxItems: 100, items: { type: 'string', minLength: 1 } } } },
  },
  'PATCH /api/sessions/{id}/plugins': {
    source: 'packages/kernel/src/mcp/plugin-registry.ts (change)',
    schema: { type: 'object', additionalProperties: false, required: ['id', 'enabled', 'revision'], properties: {
      id: { type: 'string', minLength: 1, maxLength: 256 }, enabled: { type: 'boolean' },
      revision: { type: 'string', minLength: 64, maxLength: 64 }, confirmed: { type: 'boolean' } } },
  },
  'POST /api/sessions/{id}/deliveries/{runId}/check': {
    source: 'packages/kernel/src/supervisor/orchestrator.ts (checkDelivery)',
    schema: { type: 'object', additionalProperties: false, required: ['revision', 'candidate'], properties: {
      revision: { type: 'number' }, candidate: { type: 'string' } } },
  },
};
/** Statuses that come from a thrown error object rather than a literal. */
const DYNAMIC_ERRORS: Record<string, Array<[number, string]>> = {
  'POST /api/sessions/{id}/uploads': [[400, 'INVALID_FORM_DATA'], [413, 'UPLOAD_TOO_LARGE'], [413, 'UPLOAD_FILE_TOO_LARGE'], [413, 'UPLOAD_TOO_MANY_FILES']],
};
/** Routes that answer with file bytes instead of JSON. */
const BINARY: Record<string, string> = {
  'GET /api/uploads/{sessionId}/{filename}': 'The stored attachment; Content-Type is the type recorded at upload.',
  'GET /api/workspace/asset': 'The file; Content-Type from its extension (images, SVG, HTML, PDF), X-Content-Type-Options: nosniff.',
};

export interface Generated {
  files: Record<string, string>;
  /** Every operation of openapi.yaml, including the rust-only ones. */
  operations: string[];
  /** Operations from world-operations.json (`x-kernel: rust-only`): in the contract, not served by the TypeScript kernel. */
  rustOnly: string[];
  serverEvents: string[];
  clientMessages: string[];
  opaque: string[];
}

/** One entry of world-operations.json; type names are exports of @agent-office/shared. */
export interface DeclaredOperation {
  method: string;
  path: string;
  description: string;
  pathParameters?: Array<{ name: string; type: string }>;
  query?: string;
  requestBody?: string;
  responses: Record<string, string>;
  errors?: Record<string, string[]>;
  events?: string[];
}

const TYPE_NAME = /^[A-Z][A-Za-z0-9]*$/;

function readWorldOperations(): DeclaredOperation[] {
  return checkWorldOperations(JSON.parse(readFileSync(worldFile, 'utf8')));
}

/** Checks the content of world-operations.json against itself and against WORLD_ROUTES / WORLD_ERROR_CODES; throws on the first problem. */
export function checkWorldOperations(doc: unknown): DeclaredOperation[] {
  const list = (doc as { operations?: DeclaredOperation[] } | null)?.operations;
  if (!Array.isArray(list) || !list.length) throw new Error('world-operations.json: no operations');
  const keys = new Set<string>();
  for (const op of list) {
    const key = op.method + ' ' + op.path;
    if (!METHODS.has(op.method.toLowerCase()) || op.method !== op.method.toUpperCase()) throw new Error('world-operations.json: bad method in ' + key);
    if (!op.path.startsWith('/api/')) throw new Error('world-operations.json: path outside /api: ' + key);
    if (keys.has(key)) throw new Error('world-operations.json: duplicate ' + key);
    keys.add(key);
    if (typeof op.description !== 'string' || op.description.trim().length < 20) throw new Error('world-operations.json: ' + key + ' needs a description');
    const inPath = [...op.path.matchAll(/\{(\w+)\}/g)].map(m => m[1]);
    const declared = (op.pathParameters ?? []).map(p => p.name);
    if (JSON.stringify(inPath) !== JSON.stringify(declared)) throw new Error('world-operations.json: path parameters of ' + key + ' are ' + inPath.join(',') + ', declared ' + declared.join(','));
    const successes = Object.keys(op.responses ?? {});
    if (!successes.length || successes.some(s => !/^2\d\d$/.test(s))) throw new Error('world-operations.json: ' + key + ' needs 2xx responses only in responses');
    for (const [status, codes] of Object.entries(op.errors ?? {})) {
      if (!/^[45]\d\d$/.test(status) || ['401', '403', '500'].includes(status)) throw new Error('world-operations.json: ' + key + ' error status ' + status);
      if (!Array.isArray(codes) || !codes.length) throw new Error('world-operations.json: ' + key + ' ' + status + ' needs codes');
    }
    for (const name of typeNames(op)) if (!TYPE_NAME.test(name)) throw new Error('world-operations.json: ' + key + ' type ' + name);
  }
  const routes = Object.values(WORLD_ROUTES).map(r => r.method + ' ' + r.path).sort();
  if (JSON.stringify([...keys].sort()) !== JSON.stringify(routes)) {
    throw new Error('world-operations.json and WORLD_ROUTES in packages/shared/src/world.ts list different operations');
  }
  const codes = [...new Set(list.flatMap(op => Object.values(op.errors ?? {}).flat()))].sort();
  if (JSON.stringify(codes) !== JSON.stringify([...WORLD_ERROR_CODES].sort())) {
    throw new Error('world-operations.json and WORLD_ERROR_CODES in packages/shared/src/world.ts list different error codes');
  }
  return list;
}

/** Shared type names an operation refers to; the path parameter type "string" is not one. */
function typeNames(op: DeclaredOperation): string[] {
  return [
    ...(op.pathParameters ?? []).map(p => p.type).filter(t => t !== 'string'),
    ...(op.query ? [op.query] : []),
    ...(op.requestBody ? [op.requestBody] : []),
    ...Object.values(op.responses ?? {}),
  ];
}

function program(world: DeclaredOperation[]): { program: ts.Program; virtual: ts.SourceFile } {
  const parsed = ts.getParsedCommandLineOfConfigFile(path.join(kernelDir, 'tsconfig.json'), {}, {
    ...ts.sys, onUnRecoverableConfigFileDiagnostic: d => { throw new Error(String(d.messageText)); },
  });
  if (!parsed) throw new Error('cannot read kernel tsconfig');
  const lines = Object.entries(BODY_TYPES).map(([, expr], i) => `export type Body${i} = ${expr};`);
  const shared = [...new Set(world.flatMap(typeNames))].sort();
  lines.push(...shared.map(name => `export type World_${name} = import('@agent-office/shared').${name};`));
  const virtualText = lines.join('\n') + '\n';
  const host = ts.createCompilerHost(parsed.options);
  const getSourceFile = host.getSourceFile.bind(host);
  host.getSourceFile = (name, lang, ...rest) =>
    path.resolve(name) === virtualFile ? ts.createSourceFile(name, virtualText, lang) : getSourceFile(name, lang, ...rest);
  const fileExists = host.fileExists.bind(host);
  host.fileExists = name => path.resolve(name) === virtualFile || fileExists(name);
  const p = ts.createProgram([serverFile, protocolFile, virtualFile], { ...parsed.options, noEmit: true }, host);
  return { program: p, virtual: p.getSourceFile(virtualFile)! };
}

function isCall(node: ts.Node, object: string, member: string): node is ts.CallExpression {
  if (!ts.isCallExpression(node) || !ts.isPropertyAccessExpression(node.expression)) return false;
  return node.expression.name.text === member && node.expression.expression.getText() === object;
}

function literalStatus(node: ts.Expression | undefined): number | undefined {
  if (!node) return 200;
  return ts.isNumericLiteral(node) ? Number(node.text) : undefined;
}

const toOpenApiPath = (honoPath: string) => honoPath === '*' ? '/{uiPath}' : honoPath.replace(/:([A-Za-z]+)/g, '{$1}');

function withoutNull(type: ts.Type): ts.Type[] {
  return type.isUnion() ? type.types.filter(t => !(t.flags & (ts.TypeFlags.Null | ts.TypeFlags.Undefined))) : [type];
}

export function generate(): Generated {
  const world = readWorldOperations();
  const { program: p, virtual } = program(world);
  const unresolved = p.getSemanticDiagnostics(virtual);
  if (unresolved.length) {
    throw new Error('contract types do not resolve: ' + unresolved.map(d => ts.flattenDiagnosticMessageText(d.messageText, ' ')).join('; '));
  }
  const checker = p.getTypeChecker();
  const sharedType = (name: string): ts.Type => {
    const alias = virtual.statements.find((s): s is ts.TypeAliasDeclaration => ts.isTypeAliasDeclaration(s) && s.name.text === 'World_' + name);
    if (!alias) throw new Error('no virtual alias for ' + name);
    return checker.getTypeAtLocation(alias.name);
  };
  const server = p.getSourceFile(serverFile)!;
  const http = new TypeSchemas(checker, '#/components/schemas/');
  const bodyAliases = new Map<string, ts.Type>();
  Object.keys(BODY_TYPES).forEach((key, i) => {
    const alias = virtual.statements[i] as ts.TypeAliasDeclaration;
    bodyAliases.set(key, checker.getTypeAtLocation(alias.name));
  });

  const paths: Record<string, Record<string, unknown>> = {};
  const operations: string[] = [];
  const visit = (node: ts.Node) => {
    if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression) &&
        node.expression.expression.getText() === 'app' && METHODS.has(node.expression.name.text) &&
        node.arguments.length >= 2 && ts.isStringLiteral(node.arguments[0])) {
      const method = node.expression.name.text;
      const honoPath = (node.arguments[0] as ts.StringLiteral).text;
      const oasPath = toOpenApiPath(honoPath);
      const key = method.toUpperCase() + ' ' + oasPath;
      operations.push(key);
      (paths[oasPath] ??= {})[method] = honoPath === '*'
        ? staticUiOperation()
        : describe(key, honoPath, node.arguments[node.arguments.length - 1]);
      return;
    }
    const module = routeModule(node);
    if (module) {
      visit(module);
      return;
    }
    ts.forEachChild(node, visit);
  };

  /** The body of a `registerXRoutes(app, ...)` function that server.ts calls, if `node` is such a call. */
  const routeModule = (node: ts.Node): ts.Node | undefined => {
    if (!ts.isCallExpression(node) || !ts.isIdentifier(node.expression) || !/^register\w*Routes$/.test(node.expression.text)) return undefined;
    if (!node.arguments[0] || node.arguments[0].getText() !== 'app') return undefined;
    let symbol = checker.getSymbolAtLocation(node.expression);
    if (symbol && symbol.flags & ts.SymbolFlags.Alias) symbol = checker.getAliasedSymbol(symbol);
    const decl = symbol?.declarations?.find(ts.isFunctionDeclaration);
    if (!decl?.body) throw new Error('cannot resolve route module ' + node.expression.text);
    const router = decl.parameters[0]?.name.getText();
    if (router !== 'app') throw new Error(node.expression.text + ': the router parameter must be named app');
    return decl.body;
  };

  const describe = (key: string, honoPath: string, handler: ts.Node) => {
    const query = new Set<string>();
    const headers = new Set<string>();
    const successes = new Map<number, JsonSchema[]>();
    const errors = new Map<number, Set<string>>();
    let body: { schema: JsonSchema; required: boolean; text?: boolean } | undefined;
    const addError = (status: number, code?: string) => {
      const set = errors.get(status) ?? new Set<string>();
      if (code) set.add(code);
      errors.set(status, set);
    };
    const walk = (node: ts.Node) => {
      if (isCall(node, 'c.req', 'query') && ts.isStringLiteral(node.arguments[0])) query.add(node.arguments[0].text);
      if (isCall(node, 'c.req', 'header') && ts.isStringLiteral(node.arguments[0])) headers.add(node.arguments[0].text);
      if (isCall(node, 'c', 'json')) {
        const status = literalStatus(node.arguments[1]);
        if (status === undefined) {
          for (const [s, code] of DYNAMIC_ERRORS[key] ?? []) addError(s, code);
          if (!DYNAMIC_ERRORS[key]) throw new Error('non-literal status without a DYNAMIC_ERRORS entry: ' + key);
        } else {
          const list = successes.get(status) ?? [];
          list.push(http.schema(checker.getTypeAtLocation(node.arguments[0]), key + ' ' + status));
          successes.set(status, list);
        }
      }
      if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && ERROR_HELPERS.has(node.expression.text)) {
        const status = literalStatus(node.arguments[1]);
        const code = node.arguments[3] && ts.isStringLiteral(node.arguments[3]) ? node.arguments[3].text : undefined;
        if (status !== undefined) addError(status, code);
      }
      if (ts.isAsExpression(node) && /c\.req\.json\(/.test(node.expression.getText())) {
        const types = withoutNull(checker.getTypeFromTypeNode(node.type));
        const type = types.length === 1 ? types[0] : checker.getTypeFromTypeNode(node.type);
        body = { schema: http.schema(type, key + ' body'), required: !/\(\)\s*=>\s*\(\{\}\)/.test(node.expression.getText()) };
      }
      if (isCall(node, 'c.req', 'text')) body ??= { schema: {}, required: true, text: true };
      ts.forEachChild(node, walk);
    };
    walk(handler);
    if (bodyAliases.has(key)) body = { schema: http.schema(bodyAliases.get(key)!, key + ' body'), required: true };
    if (BODY_SCHEMAS[key]) body = { schema: BODY_SCHEMAS[key].schema, required: true };
    if (!body && /c\.req\.json\(/.test(handler.getText()) && !key.startsWith('POST /api/repo/')) {
      throw new Error('request body without a type: ' + key);
    }
    if (honoPath.startsWith('/api/repo/')) addError(403, 'WORKSPACE_FORBIDDEN');
    if (key === 'GET /api/sessions/{id}/recoveries') headers.add('X-Delivery-View');

    const parameters: unknown[] = [];
    for (const name of honoPath.match(/:([A-Za-z]+)/g) ?? []) {
      parameters.push({ name: name.slice(1), in: 'path', required: true, schema: { type: 'string' } });
    }
    for (const name of [...query].sort()) parameters.push({ name, in: 'query', required: false, schema: { type: 'string' } });
    for (const name of [...headers].sort()) parameters.push({ name, in: 'header', required: false, schema: { type: 'string' } });

    const responses: Record<string, unknown> = {};
    for (const [status, list] of [...successes].sort((a, b) => a[0] - b[0])) {
      const unique = dedupe(list);
      responses[String(status)] = {
        description: 'Success',
        content: { 'application/json': { schema: unique.length === 1 ? unique[0] : { anyOf: unique } } },
      };
    }
    if (BINARY[key]) {
      responses['200'] = { description: BINARY[key], content: { '*/*': { schema: { type: 'string', contentEncoding: 'binary' } } } };
    }
    if (!Object.keys(responses).length) throw new Error('no success response found: ' + key);
    for (const [status, codes] of [...errors].sort((a, b) => a[0] - b[0])) {
      responses[String(status)] = errorResponse(status, codes);
    }
    responses['401'] = { $ref: '#/components/responses/Unauthorized' };
    responses['403'] ??= { $ref: '#/components/responses/Forbidden' };
    if (responses['403'] && !('$ref' in (responses['403'] as object))) {
      (responses['403'] as { description: string }).description += ' Also returned by the Host/Origin guard, without code.';
    }
    responses['500'] = { $ref: '#/components/responses/InternalError' };

    const op: Record<string, unknown> = { operationId: operationId(key), 'x-hono-path': honoPath };
    if (parameters.length) op.parameters = parameters;
    if (body) {
      op.requestBody = {
        required: body.required,
        content: body.text
          ? { 'application/json': { schema: body.schema } }
          : key === 'POST /api/sessions/{id}/uploads'
            ? { 'multipart/form-data': { schema: { type: 'object' } } }
            : { 'application/json': { schema: body.schema } },
      };
      if (BODY_SCHEMAS[key]) (op.requestBody as Record<string, unknown>)['x-source'] = BODY_SCHEMAS[key].source;
    }
    if (key === 'POST /api/sessions/{id}/uploads') {
      op.requestBody = { required: true, content: { 'multipart/form-data': { schema: { type: 'object', description: 'One or more file parts; limits in packages/kernel/src/uploads/multipart-stream.ts.' } } } };
    }
    op.responses = responses;
    return op;
  };

  /** An operation from world-operations.json, described from its declared types instead of a handler. */
  const declaredOperation = (key: string, op: DeclaredOperation) => {
    const parameters: unknown[] = [];
    for (const param of op.pathParameters ?? []) {
      const schema = param.type === 'string' ? { type: 'string' } : http.schema(sharedType(param.type), key + ' ' + param.name);
      parameters.push({ name: param.name, in: 'path', required: true, schema });
    }
    if (op.query) {
      const query = sharedType(op.query);
      const props = checker.getPropertiesOfType(query).slice().sort((a, b) => a.getName().localeCompare(b.getName()));
      for (const prop of props) {
        const decl = prop.valueDeclaration ?? prop.declarations?.[0];
        const type = decl ? checker.getTypeOfSymbolAtLocation(prop, decl) : checker.getTypeOfSymbol(prop);
        parameters.push({ name: prop.getName(), in: 'query', required: (prop.flags & ts.SymbolFlags.Optional) === 0,
          schema: http.schema(type, key + ' ?' + prop.getName()) });
      }
    }
    const responses: Record<string, unknown> = {};
    for (const [status, name] of Object.entries(op.responses)) {
      responses[status] = { description: 'Success', content: { 'application/json': { schema: http.schema(sharedType(name), key + ' ' + status) } } };
    }
    for (const [status, codes] of Object.entries(op.errors ?? {}).sort((a, b) => Number(a[0]) - Number(b[0]))) {
      responses[status] = errorResponse(Number(status), new Set(codes));
    }
    responses['401'] = { $ref: '#/components/responses/Unauthorized' };
    responses['403'] = { $ref: '#/components/responses/Forbidden' };
    responses['500'] = { $ref: '#/components/responses/InternalError' };
    const out: Record<string, unknown> = {
      operationId: operationId(key),
      'x-kernel': RUST_ONLY,
      'x-source': 'docs/kernel-contract/world-operations.json',
      description: op.description,
    };
    if (parameters.length) out.parameters = parameters;
    if (op.requestBody) {
      out.requestBody = { required: true, content: { 'application/json': { schema: http.schema(sharedType(op.requestBody), key + ' body') } } };
    }
    out.responses = responses;
    if (op.events?.length) out['x-events'] = op.events;
    return out;
  };

  visit(server);
  const rustOnly: string[] = [];
  for (const op of world) {
    const key = op.method + ' ' + op.path;
    const method = op.method.toLowerCase();
    if (paths[op.path]?.[method]) throw new Error(key + ' is registered by server.ts and declared in world-operations.json');
    (paths[op.path] ??= {})[method] = declaredOperation(key, op);
    operations.push(key);
    rustOnly.push(key);
  }
  // The value is an integer by rule (see PROTOCOL_VERSION); TypeScript only says number.
  const health = (paths['/api/health'].get as any).responses['200'].content['application/json'].schema;
  health.properties.protocolVersion = { type: 'integer', minimum: 1 };

  const ws = wsSchemas(p, checker);
  for (const op of world) {
    for (const event of op.events ?? []) {
      if (!ws.serverTypes.includes(event)) throw new Error('world-operations.json: ' + op.method + ' ' + op.path + ' names unknown event ' + event);
    }
  }
  const doc = {
    openapi: '3.1.0',
    info: {
      title: 'AgentFlagship kernel HTTP interface',
      version: String(readProtocolVersion()),
      description: 'Generated from packages/kernel/src/server.ts (and the route modules it registers) by packages/kernel/test/support/contract/generate.ts. ' +
        'Operations marked x-kernel: rust-only come from docs/kernel-contract/world-operations.json; only the Rust kernel serves them. ' +
        'Do not edit by hand. info.version is the protocolVersion. Prose: docs/kernel-contract/README.md.',
    },
    servers: [{ url: 'http://127.0.0.1:{port}', variables: { port: { default: '3001' } } }],
    security: [{ sessionToken: [] }],
    paths: Object.fromEntries(Object.entries(paths).sort((a, b) => a[0].localeCompare(b[0]))),
    components: {
      securitySchemes: {
        sessionToken: { type: 'http', scheme: 'bearer', description: 'The token from the ready signal (IPC message or --ready-file). Required on every /api/* route.' },
      },
      responses: {
        Unauthorized: errorResponse(401, new Set(), 'Missing or wrong session token. Sets WWW-Authenticate: Bearer. Body has no code.'),
        Forbidden: errorResponse(403, new Set(), 'Host is not 127.0.0.1:<port> or localhost:<port>, or Origin is present and not the same origin. Body has no code.'),
        InternalError: errorResponse(500, new Set(['INTERNAL_ERROR']), 'Unhandled error in a handler.'),
      },
      schemas: { ApiErrorResponse: apiErrorSchema(), ...sortKeys(http.defs) },
    },
  };
  const files: Record<string, string> = {
    'openapi.yaml': '# Generated file. Refresh: pnpm --filter @agent-office/kernel exec tsx test/support/contract/generate.ts --write\n' + toYaml(doc),
    'ws/server-events.schema.json': JSON.stringify(ws.server, null, 2) + '\n',
    'ws/client-messages.schema.json': JSON.stringify(ws.client, null, 2) + '\n',
  };
  return {
    files,
    operations,
    rustOnly,
    serverEvents: ws.serverTypes,
    clientMessages: ws.clientTypes,
    opaque: [...http.opaque, ...ws.opaque].sort(),
  };
}

function wsSchemas(p: ts.Program, checker: ts.TypeChecker) {
  const source = p.getSourceFile(protocolFile)!;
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

function staticUiOperation() {
  return {
    operationId: 'getUiFile',
    'x-hono-path': '*',
    'x-only-when': 'AGENT_OFFICE_UI_DIST names a folder with index.html',
    security: [],
    description: 'Static UI. Paths without an extension fall back to index.html. /api and /ws paths are never served here. ' +
      'Every response carries Content-Security-Policy (see process.md).',
    parameters: [{ name: 'uiPath', in: 'path', required: true, schema: { type: 'string' } }],
    responses: {
      '200': { description: 'File bytes', content: { '*/*': { schema: { type: 'string', contentEncoding: 'binary' } } } },
      '400': { description: 'Path is not valid percent-encoding (text body).' },
      '403': { description: 'Path resolves outside the UI folder (text body), or the Host/Origin guard refused it (JSON).' },
      '404': { description: 'A path with an extension that does not exist.' },
    },
  };
}

function apiErrorSchema(): JsonSchema {
  return { type: 'object', required: ['error'], properties: { error: { type: 'string' }, code: { type: 'string' } } };
}

function errorResponse(status: number, codes: Set<string>, description = 'Error') {
  const schema: JsonSchema = codes.size
    ? { allOf: [{ $ref: '#/components/schemas/ApiErrorResponse' }], 'x-codes': [...codes].sort() }
    : { $ref: '#/components/schemas/ApiErrorResponse' };
  return { description: status + ' ' + description, content: { 'application/json': { schema } } };
}

function operationId(key: string): string {
  const [method, p] = key.split(' ');
  const words = p.split(/[/{}-]+/).filter(Boolean).map((w, i) => (i === 0 ? w : w[0].toUpperCase() + w.slice(1)));
  return method.toLowerCase() + words.map(w => w[0].toUpperCase() + w.slice(1)).join('');
}

function dedupe(list: JsonSchema[]): JsonSchema[] {
  const seen = new Map<string, JsonSchema>();
  for (const s of list) seen.set(JSON.stringify(s), s);
  return [...seen.values()];
}

function sortKeys<T>(record: Record<string, T>): Record<string, T> {
  return Object.fromEntries(Object.entries(record).sort((a, b) => a[0].localeCompare(b[0])));
}

function readProtocolVersion(): number {
  const match = readFileSync(protocolFile, 'utf8').match(/export const PROTOCOL_VERSION: number = (\d+);/);
  if (!match) throw new Error('PROTOCOL_VERSION not found in protocol.ts');
  return Number(match[1]);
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
  console.log(JSON.stringify({ operations: result.operations.length, rustOnly: result.rustOnly.length, serverEvents: result.serverEvents.length,
    clientMessages: result.clientMessages.length, opaque: result.opaque }, null, 2));
}
