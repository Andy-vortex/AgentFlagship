import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { Ajv2020, type ValidateFunction } from 'ajv/dist/2020.js';
import { parse } from 'yaml';

export const packageDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
export const repoRoot = path.resolve(packageDir, '../..');
export const contractDir = path.join(repoRoot, 'docs', 'kernel-contract');

type Json = Record<string, unknown>;
export interface Operation {
  key: string;
  method: string;
  path: string;
  op: Json;
}

const openapi = parse(readFileSync(path.join(contractDir, 'openapi.yaml'), 'utf8')) as Json;
const serverEvents = JSON.parse(readFileSync(path.join(contractDir, 'ws', 'server-events.schema.json'), 'utf8')) as Json;
const clientMessages = JSON.parse(readFileSync(path.join(contractDir, 'ws', 'client-messages.schema.json'), 'utf8')) as Json;

const HTTP_ID = 'urn:agentflagship:kernel-http';
const ajv = new Ajv2020({ strict: false, allErrors: true, validateFormats: false });

/** OpenAPI keeps shared schemas under components; give them a JSON Schema home and rewrite the refs. */
function rewrite(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(rewrite);
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).map(([k, v]) =>
      [k, k === '$ref' && typeof v === 'string' && v.startsWith('#/components/schemas/')
        ? HTTP_ID + '#/$defs/' + v.slice('#/components/schemas/'.length) : rewrite(v)]));
  }
  return value;
}
const components = openapi.components as Json;
ajv.addSchema({ $id: HTTP_ID, $defs: rewrite(components.schemas) as Json });
ajv.addSchema({ ...serverEvents, $id: 'urn:agentflagship:ws-server' });
ajv.addSchema({ ...clientMessages, $id: 'urn:agentflagship:ws-client' });

export const operations: Operation[] = Object.entries(openapi.paths as Record<string, Json>).flatMap(([p, methods]) =>
  Object.entries(methods).map(([method, op]) => ({ key: method.toUpperCase() + ' ' + p, method: method.toUpperCase(), path: p, op: op as Json })));
const byKey = new Map(operations.map(o => [o.key, o]));

export const serverEventTypes: string[] = ((serverEvents.oneOf as Json[]).map(r => String(r.$ref).replace('#/$defs/message.', '')));
export const clientMessageTypes: string[] = ((clientMessages.oneOf as Json[]).map(r => String(r.$ref).replace('#/$defs/message.', '')));
export const protocolVersion = Number((openapi.info as Json).version);

export function operation(key: string): Operation {
  const found = byKey.get(key);
  if (!found) throw new Error('not in openapi.yaml: ' + key);
  return found;
}

function resolveResponse(response: Json): Json {
  const ref = response.$ref;
  if (typeof ref === 'string') return (components.responses as Json)[ref.split('/').pop()!] as Json;
  return response;
}

const validators = new Map<string, ValidateFunction | null>();
/** The JSON Schema for one declared status, or null when the status declares no JSON body. Throws for an undeclared status. */
function responseValidator(key: string, status: number): ValidateFunction | null {
  const id = key + ' ' + status;
  if (validators.has(id)) return validators.get(id)!;
  const responses = operation(key).op.responses as Json;
  const declared = responses[String(status)];
  if (!declared) throw new Error(`${key} answered ${status}, which openapi.yaml does not declare (declared: ${Object.keys(responses).join(', ')})`);
  const content = resolveResponse(declared as Json).content as Json | undefined;
  const json = content?.['application/json'] as Json | undefined;
  const validate = json ? ajv.compile(rewrite(json.schema) as Json) : null;
  validators.set(id, validate);
  return validate;
}

export function declaredCodes(key: string, status: number): string[] | undefined {
  const declared = resolveResponse((operation(key).op.responses as Json)[String(status)] as Json);
  const schema = ((declared.content as Json)?.['application/json'] as Json)?.schema as Json | undefined;
  return schema?.['x-codes'] as string[] | undefined;
}

export function checkResponse(key: string, status: number, contentType: string | null, body: unknown): void {
  const validate = responseValidator(key, status);
  if (!validate) return;
  if (!contentType?.includes('application/json')) throw new Error(`${key} ${status}: expected JSON, got ${contentType}`);
  if (!validate(body)) {
    throw new Error(`${key} ${status}: body does not match openapi.yaml\n${ajv.errorsText(validate.errors, { separator: '\n' })}\n` +
      JSON.stringify(body).slice(0, 2000));
  }
  if (status >= 400 && body && typeof body === 'object' && 'code' in body) {
    const codes = declaredCodes(key, status);
    const code = (body as { code?: unknown }).code;
    if (codes && code !== undefined && !codes.includes(String(code))) {
      throw new Error(`${key} ${status}: error code ${String(code)} is not among the declared ${codes.join(', ')}`);
    }
  }
}

const eventValidators = new Map<string, ValidateFunction>();
export function checkServerEvent(event: unknown): string {
  const type = (event as { type?: unknown })?.type;
  if (typeof type !== 'string' || !serverEventTypes.includes(type)) throw new Error('unknown server event type: ' + String(type));
  let validate = eventValidators.get(type);
  if (!validate) {
    validate = ajv.getSchema('urn:agentflagship:ws-server#/$defs/message.' + type)!;
    eventValidators.set(type, validate);
  }
  if (!validate(event)) {
    throw new Error(`event ${type} does not match server-events.schema.json\n${ajv.errorsText(validate.errors, { separator: '\n' })}\n` +
      JSON.stringify(event).slice(0, 2000));
  }
  return type;
}

export function checkClientMessage(message: unknown): void {
  const type = String((message as { type?: unknown })?.type);
  const validate = ajv.getSchema('urn:agentflagship:ws-client#/$defs/message.' + type);
  if (!validate || !validate(message)) throw new Error('client message does not match client-messages.schema.json: ' + JSON.stringify(message));
}
