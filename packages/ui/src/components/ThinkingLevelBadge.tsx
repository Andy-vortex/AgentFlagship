import React from 'react';
import {
  Brain,
  Coins,
  Crown,
  Leaf,
  Route,
  ShieldAlert,
  Sparkles,
  Zap,
} from 'lucide-react';
import {
  getRouteStageMeta,
  getThinkingLevelMeta,
  type RouteStage,
  type ThinkingLevel,
} from '@agent-office/shared';

interface ThinkingLevelBadgeProps {
  level: ThinkingLevel;
  prefix?: string;
  compact?: boolean;
  reason?: string;
  testId?: string;
  className?: string;
}

/**
 * 统一思考强度徽章：用于方案卡、指令舱预判、监视栏、2D 节点与底部遥测栏
 */
export const ThinkingLevelBadge: React.FC<ThinkingLevelBadgeProps> = ({
  level,
  prefix,
  compact = false,
  reason,
  testId,
  className = '',
}) => {
  const meta = getThinkingLevelMeta(level);
  const Icon = level === 'high' ? Brain : level === 'low' ? Zap : Sparkles;

  return (
    <span
      data-testid={testId}
      data-thinking-level={level}
      title={reason ? `${meta.label} · ${reason}` : `${meta.label} · ${meta.description}`}
      className={`inline-flex items-center gap-1 rounded border font-medium whitespace-nowrap shrink-0 ${
        compact ? 'px-1 py-[1px] text-ao-caption leading-none' : 'px-1.5 py-0.5 text-ao-caption'
      } ${className}`}
      style={{
        color: meta.color,
        backgroundColor: meta.bgColor,
        borderColor: meta.borderColor,
      }}
    >
      <Icon className={compact ? 'w-2.5 h-2.5 shrink-0' : 'w-3 h-3 shrink-0'} />
      <span>
        {prefix ?? ''}
        {compact ? meta.shortLabel : meta.label}
      </span>
    </span>
  );
};

interface RouteStageBadgeProps {
  stage: RouteStage;
  modelId?: string;
  reason?: string;
  fallbackTrail?: string[];
  compact?: boolean;
  testId?: string;
  className?: string;
}

/**
 * 成本感知模型路由阶段徽章：旗舰规划 / 免费路由 / 便宜模型 / 手工兜底 / 默认路由
 */
export const RouteStageBadge: React.FC<RouteStageBadgeProps> = ({
  stage,
  modelId,
  reason,
  fallbackTrail,
  compact = false,
  testId,
  className = '',
}) => {
  const meta = getRouteStageMeta(stage);
  const Icon =
    stage === 'supervisor-flagship'
      ? Crown
      : stage === 'worker-free'
        ? Leaf
        : stage === 'worker-cheap'
          ? Coins
          : stage === 'worker-fallback'
            ? ShieldAlert
            : Route;

  const tooltipLines = [
    `${meta.label}${modelId ? ` · ${modelId}` : ''}`,
    reason || meta.description,
    ...(fallbackTrail && fallbackTrail.length > 0 ? [`链路: ${fallbackTrail.join(' → ')}`] : []),
  ];

  return (
    <span
      data-testid={testId}
      data-route-stage={stage}
      title={tooltipLines.join('\n')}
      className={`inline-flex items-center gap-1 rounded border font-medium whitespace-nowrap shrink-0 ${
        compact ? 'px-1 py-[1px] text-ao-caption leading-none' : 'px-1.5 py-0.5 text-ao-caption'
      } ${className}`}
      style={{
        color: meta.color,
        backgroundColor: meta.bgColor,
        borderColor: meta.borderColor,
      }}
    >
      <Icon className={compact ? 'w-2.5 h-2.5 shrink-0' : 'w-3 h-3 shrink-0'} />
      <span>{compact ? meta.shortLabel : meta.label}</span>
    </span>
  );
};
