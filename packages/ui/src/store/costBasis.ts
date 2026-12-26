import type { AgentInfo, ModelRoutingPolicy, ProviderConfig } from '@agent-office/shared';

type Basis = { routingPolicy: ModelRoutingPolicy; agents: AgentInfo[]; providers: ProviderConfig[] };

/** Whether a member is over the limit the user set (`route_exhausted` in routing.rs); how much it used otherwise is not
 *  part of a card, or its button would go off with every answer of a model. */
function spent({ quota }: AgentInfo, p: ModelRoutingPolicy): boolean {
  if (!quota) return false;
  const used = quota.usedTokens ?? 0;
  return (!!p.maxTokensPerModel && used >= p.maxTokensPerModel)
    || (quota.remainingPercent !== undefined && !quota.unlimited && quota.remainingPercent <= p.exhaustedThresholdPercent);
}

/**
 * The settings behind what a card says of members, models and cost: when they change, the card asks the kernel again
 * (shown.rs `COST`, lineup.rs). It decides nothing: the kernel compares for itself.
 */
export const costBasis = ({ routingPolicy: p, agents, providers }: Basis): string => JSON.stringify([
  p.enabled, p.preferFreeForWorkers, p.fallbackToCheapForWorkers, p.workerCliOnly, p.manualFallback,
  p.supervisorPreferredModel, p.maxTokensPerModel, p.exhaustedThresholdPercent, p.workerConcurrency,
  agents.map(a => [a.id, a.installed, a.kind, a.roleTag, a.providerId, a.taskModel, a.modelId, spent(a, p)]),
  providers.map(x => [x.id, x.models, x.selectedModel, x.maskedApiKey, x.isVerified]),
]);
