import { createRequire } from 'node:module';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { repoRoot, type FieldShape } from './generate.mts';

const requireFromConformance = createRequire(path.join(repoRoot, 'packages', 'kernel-conformance', 'package.json'));
const requireFromUi = createRequire(path.join(repoRoot, 'packages', 'ui', 'package.json'));
const yaml = requireFromConformance('yaml') as { parse(text: string): unknown };
export const { MILESTONES, WORLD_ERROR_CODES, WORLD_ROUTES } = (await import(
  pathToFileURL(requireFromUi.resolve('@agent-office/shared/world')).href,
)) as {
  MILESTONES: readonly unknown[];
  WORLD_ERROR_CODES: readonly string[];
  WORLD_ROUTES: Record<string, { method: string; path: string }>;
};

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

const METHODS = new Set(['get', 'post', 'put', 'patch', 'delete']);
const TYPE_NAME = /^[A-Z][A-Za-z0-9]*$/;

/** Shared type names an operation refers to; the path parameter type "string" is not one. */
function typeNames(op: DeclaredOperation): string[] {
  return [
    ...(op.pathParameters ?? []).map(p => p.type).filter(t => t !== 'string'),
    ...(op.query ? [op.query] : []),
    ...(op.requestBody ? [op.requestBody] : []),
    ...Object.values(op.responses ?? {}),
  ];
}

export interface WorldCheckContext {
  sharedExports?: Iterable<string>;
  serverEvents?: Iterable<string>;
}

/** Checks the content of world-operations.json against itself, WORLD_ROUTES / WORLD_ERROR_CODES, and (when given) shared type exports and server events; throws on the first problem. */
export function checkWorldOperations(doc: unknown, context: WorldCheckContext = {}): DeclaredOperation[] {
  const list = (doc as { operations?: DeclaredOperation[] } | null)?.operations;
  if (!Array.isArray(list) || !list.length) throw new Error('world-operations.json: no operations');
  const sharedExportSet = context.sharedExports ? new Set(context.sharedExports) : undefined;
  const serverEventSet = context.serverEvents ? new Set(context.serverEvents) : undefined;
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
    for (const name of typeNames(op)) {
      if (!TYPE_NAME.test(name)) throw new Error('world-operations.json: ' + key + ' type ' + name);
      if (sharedExportSet && !sharedExportSet.has(name)) {
        throw new Error('world-operations.json: ' + key + ' names unknown @agent-office/shared export ' + name);
      }
    }
    for (const event of op.events ?? []) {
      if (serverEventSet && !serverEventSet.has(event)) {
        throw new Error('world-operations.json: ' + key + ' names unknown event ' + event);
      }
    }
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

const INFORMATIVE_SCHEMA_KEYS = [
  'type', '$ref', 'const', 'enum', 'oneOf', 'anyOf', 'allOf',
  'properties', 'additionalProperties', 'items', 'prefixItems', 'not',
] as const;

function isInformativeSchema(schema: Record<string, unknown>): boolean {
  return INFORMATIVE_SCHEMA_KEYS.some(key => key in schema);
}

/**
 * Walks a frozen OpenAPI 3.1 YAML document and returns sorted locations of schema members that
 * provide no type information (e.g. `{}` with no `type`, `$ref`, combinators, or structural keys).
 */
export function findOpaqueOpenApiMembers(yamlText: string): string[] {
  const doc = yaml.parse(yamlText) as {
    paths?: Record<string, Record<string, {
      parameters?: Array<{ name?: string; schema?: unknown }>;
      requestBody?: { content?: Record<string, { schema?: unknown }> };
      responses?: Record<string, { content?: Record<string, { schema?: unknown }> }>;
    }>>;
    components?: { schemas?: Record<string, unknown> };
  } | null;
  const opaque: string[] = [];

  function walk(schema: unknown, loc: string): void {
    if (!schema || typeof schema !== 'object' || Array.isArray(schema)) return;
    const obj = schema as Record<string, unknown>;
    if (!isInformativeSchema(obj)) {
      opaque.push(loc);
      return;
    }
    if (obj.properties && typeof obj.properties === 'object' && !Array.isArray(obj.properties)) {
      for (const [key, value] of Object.entries(obj.properties as Record<string, unknown>)) {
        walk(value, `${loc}.${key}`);
      }
    }
    if (obj.additionalProperties && typeof obj.additionalProperties === 'object' && !Array.isArray(obj.additionalProperties)) {
      walk(obj.additionalProperties, `${loc}.*`);
    }
    if (obj.items && typeof obj.items === 'object' && !Array.isArray(obj.items)) {
      walk(obj.items, `${loc}[]`);
    }
    if (Array.isArray(obj.prefixItems)) {
      obj.prefixItems.forEach((value, idx) => walk(value, `${loc}[${idx}]`));
    }
    for (const combinator of ['oneOf', 'anyOf', 'allOf'] as const) {
      if (Array.isArray(obj[combinator])) {
        (obj[combinator] as unknown[]).forEach((value, idx) => walk(value, `${loc}|${idx}`));
      }
    }
  }

  for (const [routePath, methods] of Object.entries(doc?.paths ?? {})) {
    for (const [method, op] of Object.entries(methods ?? {})) {
      if (!op || typeof op !== 'object') continue;
      const prefix = `${method.toUpperCase()} ${routePath}`;
      for (const param of op.parameters ?? []) {
        if (param?.schema !== undefined) walk(param.schema, `${prefix} param.${param.name ?? ''}`);
      }
      if (op.requestBody?.content) {
        for (const media of Object.values(op.requestBody.content)) {
          if (media?.schema !== undefined) walk(media.schema, `${prefix} body`);
        }
      }
      for (const [status, resp] of Object.entries(op.responses ?? {})) {
        if (resp?.content) {
          for (const media of Object.values(resp.content)) {
            if (media?.schema !== undefined) walk(media.schema, `${prefix} ${status}`);
          }
        }
      }
    }
  }
  for (const [name, schema] of Object.entries(doc?.components?.schemas ?? {})) {
    walk(schema, `components.schemas.${name}`);
  }
  return opaque.sort();
}

/**
 * Compares the component schemas of the hand-maintained openapi.yaml with the shared types of the same
 * name: which fields there are, and which are always there. Returns the differences, one line each, and
 * how many schemas were compared (a schema that is not an object, or has no shared type of its name, is
 * not).
 */
export function compareSharedShapes(yamlText: string, shapes: Record<string, FieldShape>): { compared: number; differences: string[] } {
  const doc = yaml.parse(yamlText) as {
    components?: { schemas?: Record<string, { properties?: Record<string, unknown>; required?: string[] }> };
  } | null;
  const without = (list: readonly string[], other: readonly string[]) => list.filter(name => !other.includes(name)).sort();
  const differences: string[] = [];
  let compared = 0;
  for (const [name, schema] of Object.entries(doc?.components?.schemas ?? {})) {
    const shape = Object.hasOwn(shapes, name) ? shapes[name] : undefined;
    if (!shape || !schema.properties) continue;
    compared++;
    const fields = Object.keys(schema.properties);
    const required = schema.required ?? [];
    for (const field of without(fields, shape.fields)) differences.push(`${name}.${field}: only in openapi.yaml`);
    for (const field of without(shape.fields, fields)) differences.push(`${name}.${field}: only in packages/shared`);
    for (const field of without(required, shape.required)) differences.push(`${name}.${field}: required only in openapi.yaml`);
    for (const field of without(shape.required, required)) differences.push(`${name}.${field}: required only in packages/shared`);
  }
  return { compared, differences };
}
