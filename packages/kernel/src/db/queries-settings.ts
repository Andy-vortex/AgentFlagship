import { isAbsolute } from 'node:path';
import { randomUUID } from 'node:crypto';
import {
  DEFAULT_MODEL_ROUTING_POLICY,
  normalizePlanningTimeouts,
  type CreateCustomAgentRequest,
  type CustomAgentConfig,
  type ModelRoutingPolicy,
  type ProviderConfig,
  type ProviderType,
  type UpdateModelRoutingPolicyRequest,
  type UpsertProviderRequest,
} from '@agent-office/shared';
import { type DbRow, asString, asOptionalString, asNumber, safeParseJson, maskApiKey, MODEL_ROUTING_POLICY_KEY, CLI_MODEL_OVERRIDES_KEY } from './repository-records.js';

import type { RepositoryPorts } from './repository.js';
import { openProviderKey, secretBoxFor } from './secret-box.js';
import { sameProviderEndpoint } from '../providers/provider-endpoint.js';

type Port = Pick<RepositoryPorts,
  'db' |
  'getCliModelOverrides' |
  'getCustomAgentById' |
  'getModelRoutingPolicy' |
  'getProviderRawById' |
  'mapCustomAgentRow' |
  'mapProviderRow'
>;

// ============================================================================
// Providers
// ============================================================================

export function mapProviderRow(this: Port, row: DbRow, maskKey: boolean): ProviderConfig {
  // The column holds ciphertext; callers only ever see the decrypted or masked value.
  const rawKey = openProviderKey(this.db, asString(row.id), asString(row.api_key));
  const masked = maskApiKey(rawKey);
  return {
    id: asString(row.id),
    name: asString(row.name),
    type: asString(row.type, 'openai-compatible') as ProviderType,
    baseUrl: asString(row.base_url),
    apiKey: maskKey ? masked : rawKey,
    maskedApiKey: masked,
    models: safeParseJson<string[]>(row.models_json, []),
    selectedModel: asOptionalString(row.selected_model),
    isVerified: asNumber(row.is_verified, 0) !== 0,
    updatedAt: asNumber(row.updated_at),
  };
}

export function listProviders(this: Port, maskKey: boolean): ProviderConfig[] {
  const stmt = this.db.prepare('SELECT * FROM providers ORDER BY updated_at DESC');
  const rows = stmt.all() as DbRow[];
  return rows.map((row) => this.mapProviderRow(row, maskKey));
}

export function getProviderRawById(this: Port, providerId: string): ProviderConfig | null {
  const stmt = this.db.prepare('SELECT * FROM providers WHERE id = ?');
  const row = stmt.get(providerId) as DbRow | undefined;
  return row ? this.mapProviderRow(row, false) : null;
}

export function upsertProvider(this: Port, input: UpsertProviderRequest & { isVerified?: boolean }): ProviderConfig {
  const now = Date.now();
  const existing = input.id ? this.getProviderRawById(input.id) : null;
  const id = existing ? existing.id : input.id ?? `prov_${randomUUID().slice(0, 8)}`;

  // 编辑时如果传入空字符串或包含 **** 的脱敏占位符，则保留原有 API Key
  const incomingKey = (input.apiKey ?? '').trim();
  const shouldKeepExistingKey =
    existing !== null && (incomingKey.length === 0 || incomingKey.includes('****'));
  // A saved key follows its endpoint: moving it to another address needs the key typed again.
  if (shouldKeepExistingKey && existing.apiKey && !sameProviderEndpoint(existing.baseUrl, input.baseUrl)) {
    throw new ProviderKeyRequiredError();
  }
  // Keeping a key reuses the stored value unchanged, so a value that cannot be opened right now is not lost.
  const finalApiKey = shouldKeepExistingKey
    ? asString((this.db.prepare('SELECT api_key FROM providers WHERE id = ?').get(existing.id) as DbRow | undefined)?.api_key)
    : secretBoxFor(this.db).seal(incomingKey);

  const models = input.models && input.models.length > 0
    ? input.models
    : existing?.models ?? [];
  const selectedModel = input.selectedModel ?? existing?.selectedModel ?? models[0];
  const isVerified = input.isVerified ?? existing?.isVerified ?? false;

  if (existing) {
    const stmt = this.db.prepare(`
        UPDATE providers
        SET name = ?, type = ?, base_url = ?, api_key = ?,
            models_json = ?, selected_model = ?, is_verified = ?, updated_at = ?
        WHERE id = ?
      `);
    stmt.run(
      input.name.trim(),
      input.type,
      input.baseUrl.trim(),
      finalApiKey,
      JSON.stringify(models),
      selectedModel ?? null,
      isVerified ? 1 : 0,
      now,
      id
    );
  } else {
    const stmt = this.db.prepare(`
        INSERT INTO providers (
          id, name, type, base_url, api_key, models_json, selected_model, is_verified, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
      `);
    stmt.run(
      id,
      input.name.trim(),
      input.type,
      input.baseUrl.trim(),
      finalApiKey,
      JSON.stringify(models),
      selectedModel ?? null,
      isVerified ? 1 : 0,
      now
    );
  }

  const saved = this.getProviderRawById(id);
  if (!saved) {
    throw new Error('Failed to load saved provider');
  }
  return {
    ...saved,
    apiKey: saved.maskedApiKey ?? maskApiKey(saved.apiKey),
  };
}

export class ProviderKeyRequiredError extends Error {
  constructor() {
    super('更改了 Base URL，请重新填写 API Key');
    this.name = 'ProviderKeyRequiredError';
  }
}

export function deleteProvider(this: Port, providerId: string): boolean {
  const stmt = this.db.prepare('DELETE FROM providers WHERE id = ?');
  const res = stmt.run(providerId);
  return Number(res.changes) > 0;
}

// ============================================================================
// Custom Agents
// ============================================================================

export function mapCustomAgentRow(this: Port, row: DbRow): CustomAgentConfig {
  return {
    id: asString(row.id),
    name: asString(row.name),
    displayName: asString(row.display_name),
    providerId: asString(row.provider_id),
    modelId: asString(row.model_id),
    systemPrompt: asOptionalString(row.system_prompt),
    roleTag: asOptionalString(row.role_tag),
    createdAt: asNumber(row.created_at),
  };
}

export function listCustomAgents(this: Port): CustomAgentConfig[] {
  const stmt = this.db.prepare('SELECT * FROM custom_agents ORDER BY created_at ASC');
  const rows = stmt.all() as DbRow[];
  return rows.map((row) => this.mapCustomAgentRow(row));
}

export function getCustomAgentById(this: Port, agentId: string): CustomAgentConfig | null {
  const stmt = this.db.prepare('SELECT * FROM custom_agents WHERE id = ?');
  const row = stmt.get(agentId) as DbRow | undefined;
  return row ? this.mapCustomAgentRow(row) : null;
}

export function upsertCustomAgent(this: Port, input: CreateCustomAgentRequest): CustomAgentConfig {
  const existing = input.id ? this.getCustomAgentById(input.id) : null;
  const id = existing ? existing.id : input.id ?? `api_${randomUUID().slice(0, 8)}`;
  const now = existing ? existing.createdAt : Date.now();

  if (existing) {
    const stmt = this.db.prepare(`
        UPDATE custom_agents
        SET name = ?, display_name = ?, provider_id = ?, model_id = ?,
            system_prompt = ?, role_tag = ?
        WHERE id = ?
      `);
    stmt.run(
      input.name.trim(),
      input.displayName.trim(),
      input.providerId,
      input.modelId,
      input.systemPrompt?.trim() ?? null,
      input.roleTag?.trim() ?? null,
      id
    );
  } else {
    const stmt = this.db.prepare(`
        INSERT INTO custom_agents (
          id, name, display_name, provider_id, model_id, system_prompt, role_tag, created_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
      `);
    stmt.run(
      id,
      input.name.trim(),
      input.displayName.trim(),
      input.providerId,
      input.modelId,
      input.systemPrompt?.trim() ?? null,
      input.roleTag?.trim() ?? null,
      now
    );
  }

  const saved = this.getCustomAgentById(id);
  if (!saved) {
    throw new Error('Failed to load saved custom agent');
  }
  return saved;
}

export function deleteCustomAgent(this: Port, agentId: string): boolean {
  const stmt = this.db.prepare('DELETE FROM custom_agents WHERE id = ?');
  const res = stmt.run(agentId);
  return Number(res.changes) > 0;
}

export function getModelRoutingPolicy(this: Port): ModelRoutingPolicy {
  try {
    const stmt = this.db.prepare('SELECT value_json, updated_at FROM app_settings WHERE key = ?');
    const row = stmt.get(MODEL_ROUTING_POLICY_KEY) as DbRow | undefined;
    if (!row) {
      return { ...DEFAULT_MODEL_ROUTING_POLICY };
    }
    const parsed = safeParseJson<Partial<ModelRoutingPolicy>>(row.value_json, {});
    return {
      ...DEFAULT_MODEL_ROUTING_POLICY,
      ...parsed,
      planningTimeoutSeconds: normalizePlanningTimeouts(parsed.planningTimeoutSeconds),
      exhaustedThresholdPercent:
        typeof parsed.exhaustedThresholdPercent === 'number' &&
        Number.isFinite(parsed.exhaustedThresholdPercent)
          ? Math.max(0, Math.min(90, parsed.exhaustedThresholdPercent))
          : DEFAULT_MODEL_ROUTING_POLICY.exhaustedThresholdPercent,
      maxTokensPerModel:
        typeof parsed.maxTokensPerModel === 'number' &&
        Number.isFinite(parsed.maxTokensPerModel)
          ? Math.max(0, Math.round(parsed.maxTokensPerModel))
          : DEFAULT_MODEL_ROUTING_POLICY.maxTokensPerModel,
      workerCliOnly:
        typeof parsed.workerCliOnly === 'boolean'
          ? parsed.workerCliOnly
          : DEFAULT_MODEL_ROUTING_POLICY.workerCliOnly,
      workerTimeoutSeconds:
        typeof parsed.workerTimeoutSeconds === 'number' &&
        Number.isFinite(parsed.workerTimeoutSeconds)
          ? parsed.workerTimeoutSeconds <= 0
            ? 0
            : Math.max(30, Math.min(7200, Math.round(parsed.workerTimeoutSeconds)))
          : DEFAULT_MODEL_ROUTING_POLICY.workerTimeoutSeconds,
      workerConcurrency:
        typeof parsed.workerConcurrency === 'number' &&
        Number.isFinite(parsed.workerConcurrency)
          ? Math.max(1, Math.min(6, Math.round(parsed.workerConcurrency)))
          : DEFAULT_MODEL_ROUTING_POLICY.workerConcurrency,
      approvedVerificationChecksByWorkspace:
        parsed.approvedVerificationChecksByWorkspace &&
        typeof parsed.approvedVerificationChecksByWorkspace === 'object' &&
        !Array.isArray(parsed.approvedVerificationChecksByWorkspace)
          ? Object.fromEntries(
              Object.entries(parsed.approvedVerificationChecksByWorkspace).flatMap(
                ([workspacePath, checks]) => {
                  if (!workspacePath.trim() || !Array.isArray(checks)) return [];
                  const validChecks = Array.from(
                    new Set(checks.filter((check): check is 'test' | 'typecheck' | 'build' =>
                      check === 'test' || check === 'typecheck' || check === 'build'
                    )),
                  );
                  return validChecks.length > 0 ? [[workspacePath, validChecks]] : [];
                },
              ),
            )
          : DEFAULT_MODEL_ROUTING_POLICY.approvedVerificationChecksByWorkspace,
      supervisorSystemPrompt:
        typeof parsed.supervisorSystemPrompt === 'string' &&
        parsed.supervisorSystemPrompt.trim()
          ? parsed.supervisorSystemPrompt
          : DEFAULT_MODEL_ROUTING_POLICY.supervisorSystemPrompt,
      workerDispatchPreface:
        typeof parsed.workerDispatchPreface === 'string' &&
        parsed.workerDispatchPreface.trim()
          ? parsed.workerDispatchPreface
          : DEFAULT_MODEL_ROUTING_POLICY.workerDispatchPreface,
      updatedAt: asNumber(row.updated_at, parsed.updatedAt ?? 0),
    };
  } catch {
    return { ...DEFAULT_MODEL_ROUTING_POLICY };
  }
}

export function saveModelRoutingPolicy(this: Port, patch: UpdateModelRoutingPolicyRequest): ModelRoutingPolicy {
  const current = this.getModelRoutingPolicy();
  const now = Date.now();
  const next: ModelRoutingPolicy = {
    ...current,
    ...(patch.enabled !== undefined ? { enabled: Boolean(patch.enabled) } : {}),
    ...(patch.supervisorUseBestThinking !== undefined
      ? { supervisorUseBestThinking: Boolean(patch.supervisorUseBestThinking) }
      : {}),
    ...(patch.preferFreeForWorkers !== undefined
      ? { preferFreeForWorkers: Boolean(patch.preferFreeForWorkers) }
      : {}),
    ...(patch.fallbackToCheapForWorkers !== undefined
      ? { fallbackToCheapForWorkers: Boolean(patch.fallbackToCheapForWorkers) }
      : {}),
    ...(patch.exhaustedThresholdPercent !== undefined &&
    Number.isFinite(patch.exhaustedThresholdPercent)
      ? {
          exhaustedThresholdPercent: Math.max(
            0,
            Math.min(90, Math.round(patch.exhaustedThresholdPercent))
          ),
        }
      : {}),
    ...(patch.maxTokensPerModel !== undefined && Number.isFinite(patch.maxTokensPerModel)
      ? {
          maxTokensPerModel: Math.max(0, Math.round(patch.maxTokensPerModel)),
        }
      : {}),
    ...(patch.workerCliOnly !== undefined
      ? { workerCliOnly: Boolean(patch.workerCliOnly) }
      : {}),
    planningTimeoutSeconds: normalizePlanningTimeouts(patch.planningTimeoutSeconds ?? current.planningTimeoutSeconds),
    ...(patch.workerTimeoutSeconds !== undefined && Number.isFinite(patch.workerTimeoutSeconds)
      ? {
          workerTimeoutSeconds:
            patch.workerTimeoutSeconds <= 0
              ? 0
              : Math.max(30, Math.min(7200, Math.round(patch.workerTimeoutSeconds))),
        }
      : {}),
    ...(patch.workerConcurrency !== undefined && Number.isFinite(patch.workerConcurrency)
      ? {
          workerConcurrency: Math.max(1, Math.min(6, Math.round(patch.workerConcurrency))),
        }
      : {}),
    ...(patch.cliReviewByWorkspace !== undefined ? {
      cliReviewByWorkspace: Object.fromEntries(Object.entries(patch.cliReviewByWorkspace ?? {})
        .filter(([workspace, enabled]) => isAbsolute(workspace) && enabled === true)),
    } : {}),
    ...(patch.approvedVerificationChecksByWorkspace !== undefined
      ? {
          approvedVerificationChecksByWorkspace: Object.fromEntries(
            Object.entries(patch.approvedVerificationChecksByWorkspace).flatMap(
              ([workspacePath, checks]) => {
                if (!workspacePath.trim() || !Array.isArray(checks)) return [];
                const validChecks = Array.from(
                  new Set(checks.filter((check) =>
                    check === 'test' || check === 'typecheck' || check === 'build'
                  )),
                );
                return validChecks.length > 0 ? [[workspacePath, validChecks]] : [];
              },
            ),
          ),
        }
      : {}),
    ...(patch.supervisorPreferredModel !== undefined
      ? { supervisorPreferredModel: patch.supervisorPreferredModel.trim() || undefined }
      : {}),
    ...(patch.supervisorSystemPrompt !== undefined
      ? {
          supervisorSystemPrompt:
            patch.supervisorSystemPrompt.trim().slice(0, 4000) ||
            DEFAULT_MODEL_ROUTING_POLICY.supervisorSystemPrompt,
        }
      : {}),
    ...(patch.workerDispatchPreface !== undefined
      ? {
          workerDispatchPreface:
            patch.workerDispatchPreface.trim().slice(0, 4000) ||
            DEFAULT_MODEL_ROUTING_POLICY.workerDispatchPreface,
        }
      : {}),
    ...(patch.manualFallback !== undefined ? { manualFallback: patch.manualFallback } : {}),
    updatedAt: now,
  };

  const stmt = this.db.prepare(`
      INSERT OR REPLACE INTO app_settings (key, value_json, updated_at)
      VALUES (?, ?, ?)
    `);
  stmt.run(MODEL_ROUTING_POLICY_KEY, JSON.stringify(next), now);
  return next;
}

export function getCliModelOverrides(this: Port): Record<string, string> {
  try {
    const stmt = this.db.prepare('SELECT value_json FROM app_settings WHERE key = ?');
    const row = stmt.get(CLI_MODEL_OVERRIDES_KEY) as DbRow | undefined;
    if (!row) return {};
    const parsed = safeParseJson<Record<string, unknown>>(row.value_json, {});
    const clean: Record<string, string> = {};
    for (const [k, v] of Object.entries(parsed)) {
      if (typeof v === 'string' && v.trim()) {
        clean[k] = v.trim();
      }
    }
    return clean;
  } catch {
    return {};
  }
}

export function setCliModelOverride(this: Port, agentId: string, modelId: string | null): Record<string, string> {
  const current = this.getCliModelOverrides();
  const id = agentId.trim();
  if (!id) return current;

  if (modelId && modelId.trim()) {
    current[id] = modelId.trim();
  } else {
    delete current[id];
  }

  const now = Date.now();
  this.db
    .prepare(
      `
      INSERT OR REPLACE INTO app_settings (key, value_json, updated_at)
      VALUES (?, ?, ?)
    `
    )
    .run(CLI_MODEL_OVERRIDES_KEY, JSON.stringify(current), now);
  return current;
}
