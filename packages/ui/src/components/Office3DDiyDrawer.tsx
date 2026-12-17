import React, { useMemo, useRef, useState } from 'react';
import {
  Box,
  Clock,
  Copy,
  Download,
  Eye,
  EyeOff,
  Lamp,
  MapPin,
  Plus,
  RotateCcw,
  Sun,
  Trash2,
  Upload,
  UserRound,
  X,
} from 'lucide-react';
import type {
  Office3DDiyAnimation,
  Office3DDiyConfig,
  Office3DDiyItem,
  Office3DDiyMaterial,
  Office3DDiyShape,
  Office3DLightingMode,
} from '@agent-office/shared';

interface Office3DDiyDrawerProps {
  open: boolean;
  onClose: () => void;
  config: Office3DDiyConfig;
  onChangeConfig: (next: Office3DDiyConfig) => void;
  selectedId: string | null;
  onSelectId: (id: string | null) => void;
  pickMode: boolean;
  onTogglePickMode: () => void;
  previewHour: number | null;
  onChangePreviewHour: (hour: number | null) => void;
  liveTimeText: string;
  lampsOn: boolean;
}

const BASIC_SHAPES: { shape: Office3DDiyShape; label: string; color: string }[] = [
  { shape: 'box', label: '立方体', color: '#38bdf8' },
  { shape: 'cylinder', label: '圆柱体', color: '#34d399' },
  { shape: 'sphere', label: '球体', color: '#a78bfa' },
  { shape: 'cone', label: '圆锥体', color: '#f59e0b' },
  { shape: 'torus', label: '圆环', color: '#f472b6' },
  { shape: 'pyramid', label: '四棱锥', color: '#fb7185' },
];

const OFFICE_PROPS: {
  shape: Office3DDiyShape;
  label: string;
  color: string;
  material: Office3DDiyMaterial;
  glbUrl?: string;
}[] = [
  { shape: 'server_rack', label: '服务器机柜', color: '#22c55e', material: 'metal' },
  { shape: 'big_screen', label: '监控大屏', color: '#38bdf8', material: 'metal' },
  { shape: 'cat_bed', label: '橘猫猫窝', color: '#94a3b8', material: 'matte' },
  { shape: 'trophy', label: '金色奖杯', color: '#fbbf24', material: 'metal' },
  { shape: 'floor_lamp', label: '自动落地灯', color: '#fef3c7', material: 'matte' },
  { shape: 'glb', label: '现代沙发 (CC0)', color: '#5b6ee1', material: 'matte', glbUrl: '/models/furniture/loungeDesignSofa.glb' },
  { shape: 'glb', label: '办公转椅 (CC0)', color: '#334155', material: 'matte', glbUrl: '/models/furniture/chairDesk.glb' },
  { shape: 'glb', label: '咖啡机 (CC0)', color: '#94a3b8', material: 'metal', glbUrl: '/models/furniture/kitchenCoffeeMachine.glb' },
  { shape: 'glb', label: '高清电视 (CC0)', color: '#1e293b', material: 'metal', glbUrl: '/models/furniture/televisionModern.glb' },
  { shape: 'glb', label: '自定义 GLB URL', color: '#60a5fa', material: 'matte', glbUrl: '' },
];

const SWATCHES = ['#38bdf8', '#22c55e', '#f59e0b', '#a855f7', '#ef4444', '#fbbf24', '#f8fafc', '#1e293b'];

function formatHourLabel(hour: number): string {
  const h = Math.floor(hour);
  const m = Math.round((hour - h) * 60);
  const hh = String((h + Math.floor(m / 60)) % 24).padStart(2, '0');
  const mm = String(m % 60).padStart(2, '0');
  return `${hh}:${mm}`;
}

export const Office3DDiyDrawer: React.FC<Office3DDiyDrawerProps> = ({
  open,
  onClose,
  config,
  onChangeConfig,
  selectedId,
  onSelectId,
  pickMode,
  onTogglePickMode,
  previewHour,
  onChangePreviewHour,
  liveTimeText,
  lampsOn,
}) => {
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [importError, setImportError] = useState<string | null>(null);

  const selectedItem = useMemo(
    () => config.items.find((item) => item.id === selectedId) ?? null,
    [config.items, selectedId]
  );

  if (!open) return null;

  const setLightingMode = (lightingMode: Office3DLightingMode) => {
    onChangeConfig({ ...config, lightingMode });
  };

  const addShape = (
    shape: Office3DDiyShape,
    label: string,
    color: string,
    material: Office3DDiyMaterial = 'matte',
    glbUrl?: string
  ) => {
    const offset = (config.items.length % 6) * 0.7;
    const item: Office3DDiyItem = {
      id: `diy_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`,
      name: `${label.replace(' (CC0)', '')} ${config.items.length + 1}`,
      shape,
      x: Math.round((6.6 + offset) * 100) / 100,
      y: 0,
      z: Math.round((4.2 + (config.items.length % 4) * 0.7) * 100) / 100,
      sx: 1,
      sy: 1,
      sz: 1,
      rotationY: 0,
      color,
      material,
      animation: shape === 'trophy' || shape === 'sphere' ? 'spin' : 'none',
      ...(shape === 'glb' ? { glbUrl: glbUrl ?? '' } : {}),
      visible: true,
    };
    onChangeConfig({ ...config, items: [item, ...config.items] });
    onSelectId(item.id);
  };

  const updateSelected = (patch: Partial<Office3DDiyItem>) => {
    if (!selectedItem) return;
    onChangeConfig({
      ...config,
      items: config.items.map((item) =>
        item.id === selectedItem.id ? { ...item, ...patch } : item
      ),
    });
  };

  const duplicateItem = (item: Office3DDiyItem) => {
    const copy: Office3DDiyItem = {
      ...item,
      id: `diy_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`,
      name: `${item.name} 副本`,
      x: Math.min(15.2, Math.round((item.x + 0.7) * 100) / 100),
      z: Math.min(11.2, Math.round((item.z + 0.7) * 100) / 100),
    };
    onChangeConfig({ ...config, items: [copy, ...config.items] });
    onSelectId(copy.id);
  };

  const deleteItem = (id: string) => {
    const nextItems = config.items.filter((item) => item.id !== id);
    onChangeConfig({ ...config, items: nextItems });
    if (selectedId === id) {
      onSelectId(nextItems[0]?.id ?? null);
    }
  };

  const handleExport = () => {
    const blob = new Blob([JSON.stringify(config, null, 2)], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `agentflagship-3d-diy-${Date.now()}.json`;
    a.click();
    URL.revokeObjectURL(url);
  };

  const handleImport = async (e: React.ChangeEvent<HTMLInputElement>) => {
    setImportError(null);
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    try {
      const text = await file.text();
      const parsed = JSON.parse(text) as Partial<Office3DDiyConfig>;
      if (!parsed || !Array.isArray(parsed.items)) {
        setImportError('JSON 缺少 items 数组');
        return;
      }
      onChangeConfig({
        lightingMode:
          parsed.lightingMode === 'on' || parsed.lightingMode === 'off'
            ? parsed.lightingMode
            : 'auto',
        items: parsed.items,
        ...(typeof parsed.avatarGlbUrl === 'string' && parsed.avatarGlbUrl.trim()
          ? { avatarGlbUrl: parsed.avatarGlbUrl.trim() }
          : {}),
      });
      onSelectId(parsed.items[0]?.id ?? null);
    } catch {
      setImportError('解析 JSON 文件失败');
    }
  };

  return (
    <div
      data-testid="office3d-diy-drawer"
      className="pointer-events-auto absolute top-10 right-3 bottom-3 w-[320px] max-w-[calc(100%-24px)] z-20 rounded-xl ao-glass shadow-ao-card flex flex-col overflow-hidden"
    >
      {/* 顶栏 */}
      <div className="px-3 py-2 border-b border-ao-hairline flex items-center justify-between gap-2 ">
        <div className="flex items-center gap-1 min-w-0">
          <Box className="w-3 h-3 text-ao-muted shrink-0" />
          <span className="text-ao-body font-medium text-ao-primary truncate">
            3D 工作室 DIY 建模与灯光
          </span>
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label="关闭 DIY 建模面板"
          className="p-1 rounded-md text-ao-muted hover:text-ao-primary hover:bg-ao-hover cursor-pointer"
        >
          <X className="w-3 h-3" />
        </button>
      </div>

      {/* 内容滚动区 */}
      <div className="flex-1 overflow-y-auto p-3 space-y-3 text-ao-caption">
        {/* 1. 本机时间灯光与挂钟联动控制 */}
        <div className="p-2 rounded-lg bg-ao-canvas border border-ao-hairline space-y-2">
          <div className="flex items-center justify-between gap-2">
            <span className="font-medium text-ao-primary flex items-center gap-1">
              <Lamp className={`w-3 h-3 ${lampsOn ? 'text-amber-500' : 'text-ao-muted'}`} />
              <span>办公室灯光与时钟</span>
            </span>
            <span className="text-ao-caption font-mono-tabular text-ao-secondary">
              {liveTimeText} · {lampsOn ? '已开灯' : '已关灯'}
            </span>
          </div>

          <div className="grid grid-cols-3 gap-1 p-0.5 rounded-md bg-ao-elevated border border-ao-hairline">
            {(
              [
                { mode: 'auto', label: '自动随时间' },
                { mode: 'on', label: '常亮开灯' },
                { mode: 'off', label: '关闭室内灯' },
              ] as const
            ).map((opt) => (
              <button
                key={opt.mode}
                type="button"
                onClick={() => setLightingMode(opt.mode)}
                className={`h-6 rounded-md text-ao-caption transition-colors cursor-pointer ${
                  config.lightingMode === opt.mode
                    ? 'bg-ao-surface text-ao-primary shadow-sm font-medium'
                    : 'text-ao-muted hover:text-ao-primary'
                }`}
              >
                {opt.label}
              </button>
            ))}
          </div>

          {/* 昼夜时间调试滑块（验证自动开灯关灯与挂钟同步） */}
          <div className="space-y-1 pt-0.5">
            <div className="flex items-center justify-between text-ao-caption text-ao-muted">
              <span className="flex items-center gap-1">
                <Clock className="w-2.5 h-2.5" />
                {previewHour == null
                  ? '当前：本机实时同步'
                  : `预览时间：${formatHourLabel(previewHour)}`}
              </span>
              {previewHour != null && (
                <button
                  type="button"
                  onClick={() => onChangePreviewHour(null)}
                  className="text-sky-500 hover:underline flex items-center gap-0.5 cursor-pointer"
                >
                  <RotateCcw className="w-2 h-2" />
                  <span>恢复本机时间</span>
                </button>
              )}
            </div>
            <div className="flex items-center gap-2">
              <Sun className="w-2.5 h-2.5 text-ao-muted shrink-0" />
              <input
                type="range"
                min={0}
                max={23.75}
                step={0.25}
                value={previewHour ?? new Date().getHours() + new Date().getMinutes() / 60}
                onChange={(e) => onChangePreviewHour(Number(e.target.value))}
                className="flex-1 accent-amber-500 cursor-pointer"
              />
            </div>
          </div>
        </div>

        {/* 1.5 3D 人物角色造型设置（默认精致 3D 手办形象，也支持替换外部 .glb） */}
        <div className="p-2 rounded-lg bg-ao-canvas border border-ao-hairline space-y-1">
          <div className="flex items-center justify-between gap-2">
            <span className="font-medium text-ao-primary flex items-center gap-1">
              <UserRound className="w-3 h-3 text-ao-muted shrink-0" />
              <span>3D 人物模型</span>
            </span>
            {config.avatarGlbUrl ? (
              <button
                type="button"
                onClick={() => onChangeConfig({ ...config, avatarGlbUrl: undefined })}
                className="text-ao-caption text-sky-500 hover:underline cursor-pointer"
              >
                恢复默认 3D 人物
              </button>
            ) : (
              <span className="text-ao-caption text-emerald-600 dark:text-emerald-400">
                Kenney CC0 骨骼动画 3D 角色（8 款）
              </span>
            )}
          </div>
          <input
            type="text"
            value={config.avatarGlbUrl ?? ''}
            onChange={(e) =>
              onChangeConfig({
                ...config,
                avatarGlbUrl: e.target.value || undefined,
              })
            }
            placeholder="可选：填入自定义 3D 人物 .glb 地址（如 /models/hero.glb）"
            className="w-full h-6 px-2 rounded-md bg-ao-surface border border-ao-hairline focus:border-ao-strong outline-none text-ao-caption font-mono-tabular text-ao-primary placeholder:text-ao-muted"
          />
        </div>

        {/* 2. 添加 DIY 建模图形 */}
        <div className="space-y-2">
          <div className="flex items-center justify-between">
            <span className="text-ao-caption font-medium text-ao-secondary">基础几何建模</span>
            <button
              type="button"
              onClick={onTogglePickMode}
              className={`h-6 px-2 rounded-md border text-ao-caption flex items-center gap-1 cursor-pointer transition-colors ${
                pickMode
                  ? 'bg-sky-500/15 border-sky-500/40 text-sky-600 dark:text-sky-300 font-medium'
                  : 'bg-ao-elevated border-ao-hairline text-ao-secondary hover:text-ao-primary'
              }`}
            >
              <MapPin className="w-2.5 h-2.5" />
              <span>{pickMode ? '点击地面落点中…' : '点击地面放置'}</span>
            </button>
          </div>
          <div className="grid grid-cols-3 gap-1">
            {BASIC_SHAPES.map((item) => (
              <button
                key={item.shape}
                type="button"
                onClick={() => addShape(item.shape, item.label, item.color, 'matte')}
                className="h-6 px-2 rounded-md bg-ao-canvas hover:bg-ao-hover border border-ao-hairline text-ao-caption text-ao-primary flex items-center justify-center gap-1 cursor-pointer"
              >
                <Plus className="w-2.5 h-2.5 text-ao-muted" />
                <span>{item.label}</span>
              </button>
            ))}
          </div>

          <div className="text-ao-caption font-medium text-ao-secondary pt-1">升级办公模型 & GLB</div>
          <div className="grid grid-cols-2 gap-1">
            {OFFICE_PROPS.map((item) => (
              <button
                key={item.label}
                type="button"
                onClick={() => addShape(item.shape, item.label, item.color, item.material, item.glbUrl)}
                className="h-6 px-2 rounded-md bg-ao-canvas hover:bg-ao-hover border border-ao-hairline text-ao-caption text-ao-primary flex items-center justify-center gap-1 cursor-pointer"
              >
                <Plus className="w-2.5 h-2.5 text-ao-muted" />
                <span>{item.label}</span>
              </button>
            ))}
          </div>
        </div>

        {/* 3. 已放置 DIY 模型列表 */}
        {config.items.length > 0 && (
          <div className="space-y-1">
            <div className="flex items-center justify-between text-ao-caption text-ao-secondary">
              <span>场景自定义物体 ({config.items.length})</span>
              <button
                type="button"
                onClick={() => {
                  onChangeConfig({ ...config, items: [] });
                  onSelectId(null);
                }}
                className="text-ao-caption text-red-500 hover:underline cursor-pointer"
              >
                清空全部
              </button>
            </div>
            <div className="max-h-[120px] overflow-y-auto space-y-1 pr-0.5">
              {config.items.map((item) => {
                const active = item.id === selectedId;
                return (
                  <div
                    key={item.id}
                    onClick={() => onSelectId(item.id)}
                    className={`px-2 py-1 rounded-md border flex items-center justify-between gap-2 cursor-pointer transition-colors ${
                      active
                        ? 'bg-ao-active border-ao-hairline text-ao-primary'
                        : 'bg-ao-canvas border-ao-hairline text-ao-secondary hover:text-ao-primary'
                    }`}
                  >
                    <div className="flex items-center gap-1 min-w-0">
                      <span
                        className="w-2 h-2 rounded-full shrink-0 border border-white/30"
                        style={{ backgroundColor: item.color }}
                      />
                      <span className="truncate text-ao-caption">{item.name}</span>
                    </div>
                    <div className="flex items-center gap-1 shrink-0">
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          onChangeConfig({
                            ...config,
                            items: config.items.map((it) =>
                              it.id === item.id ? { ...it, visible: it.visible === false } : it
                            ),
                          });
                        }}
                        className="p-0.5 text-ao-muted hover:text-ao-primary"
                        title={item.visible === false ? '显示' : '隐藏'}
                      >
                        {item.visible === false ? (
                          <EyeOff className="w-2.5 h-2.5" />
                        ) : (
                          <Eye className="w-2.5 h-2.5" />
                        )}
                      </button>
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          duplicateItem(item);
                        }}
                        className="p-0.5 text-ao-muted hover:text-ao-primary"
                        title="复制"
                      >
                        <Copy className="w-2.5 h-2.5" />
                      </button>
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          deleteItem(item.id);
                        }}
                        className="p-0.5 text-ao-muted hover:text-red-500"
                        title="删除"
                      >
                        <Trash2 className="w-2.5 h-2.5" />
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
        )}

        {/* 4. 选中模型的精细参数调整 */}
        {selectedItem && (
          <div className="p-2 rounded-lg bg-ao-canvas border border-ao-hairline space-y-2">
            <div className="flex items-center justify-between gap-2">
              <input
                type="text"
                value={selectedItem.name}
                onChange={(e) => updateSelected({ name: e.target.value })}
                className="flex-1 h-6 px-2 rounded-md bg-ao-surface border border-ao-hairline text-ao-caption text-ao-primary outline-none"
              />
              <input
                type="color"
                value={selectedItem.color}
                onChange={(e) => updateSelected({ color: e.target.value })}
                className="w-5 h-6 rounded-md border border-ao-hairline cursor-pointer bg-transparent p-0"
              />
            </div>

            <div className="flex items-center gap-1 flex-wrap">
              {SWATCHES.map((col) => (
                <button
                  key={col}
                  type="button"
                  onClick={() => updateSelected({ color: col })}
                  className={`w-3.5 h-3.5 rounded-full border cursor-pointer ${
                    selectedItem.color.toLowerCase() === col ? 'ring-2 ring-ao-accent' : 'border-ao-hairline'
                  }`}
                  style={{ backgroundColor: col }}
                />
              ))}
            </div>

            {selectedItem.shape === 'glb' && (
              <div>
                <label className="block text-ao-caption text-ao-muted mb-1">
                  外部 .glb / .gltf 模型地址
                </label>
                <input
                  type="text"
                  value={selectedItem.glbUrl ?? ''}
                  onChange={(e) => updateSelected({ glbUrl: e.target.value })}
                  placeholder="/models/desk-cat.glb 或 https://..."
                  className="w-full h-6 px-2 rounded-md bg-ao-surface border border-ao-hairline text-ao-caption font-mono-tabular text-ao-primary outline-none"
                />
              </div>
            )}

            <div className="grid grid-cols-2 gap-1">
              <div>
                <label className="block text-ao-caption text-ao-muted mb-0.5">材质风格</label>
                <select
                  value={selectedItem.material}
                  onChange={(e) =>
                    updateSelected({ material: e.target.value as Office3DDiyMaterial })
                  }
                  className="w-full h-6 px-1 rounded-md bg-ao-surface border border-ao-hairline text-ao-caption text-ao-primary"
                >
                  <option value="matte">哑光</option>
                  <option value="metal">拉丝金属</option>
                  <option value="glass">透明玻璃</option>
                  <option value="neon">发光霓虹</option>
                </select>
              </div>
              <div>
                <label className="block text-ao-caption text-ao-muted mb-0.5">动态效果</label>
                <select
                  value={selectedItem.animation}
                  onChange={(e) =>
                    updateSelected({ animation: e.target.value as Office3DDiyAnimation })
                  }
                  className="w-full h-6 px-1 rounded-md bg-ao-surface border border-ao-hairline text-ao-caption text-ao-primary"
                >
                  <option value="none">静止</option>
                  <option value="spin">匀速自转</option>
                  <option value="float">悬浮呼吸</option>
                </select>
              </div>
            </div>

            {/* 坐标与缩放 */}
            <div className="space-y-1 text-ao-caption text-ao-secondary">
              <div className="flex items-center gap-2">
                <span className="w-12 shrink-0">X ({selectedItem.x.toFixed(1)})</span>
                <input
                  type="range"
                  min={0.5}
                  max={15.5}
                  step={0.1}
                  value={selectedItem.x}
                  onChange={(e) => updateSelected({ x: Number(e.target.value) })}
                  className="flex-1 cursor-pointer"
                />
              </div>
              <div className="flex items-center gap-2">
                <span className="w-12 shrink-0">Z ({selectedItem.z.toFixed(1)})</span>
                <input
                  type="range"
                  min={0.5}
                  max={11.5}
                  step={0.1}
                  value={selectedItem.z}
                  onChange={(e) => updateSelected({ z: Number(e.target.value) })}
                  className="flex-1 cursor-pointer"
                />
              </div>
              <div className="flex items-center gap-2">
                <span className="w-12 shrink-0">高度 ({selectedItem.y.toFixed(1)})</span>
                <input
                  type="range"
                  min={0}
                  max={3}
                  step={0.1}
                  value={selectedItem.y}
                  onChange={(e) => updateSelected({ y: Number(e.target.value) })}
                  className="flex-1 cursor-pointer"
                />
              </div>
              <div className="flex items-center gap-2">
                <span className="w-12 shrink-0">缩放 ({selectedItem.sx.toFixed(1)}x)</span>
                <input
                  type="range"
                  min={0.3}
                  max={3}
                  step={0.1}
                  value={selectedItem.sx}
                  onChange={(e) => {
                    const s = Number(e.target.value);
                    updateSelected({ sx: s, sy: s, sz: s });
                  }}
                  className="flex-1 cursor-pointer"
                />
              </div>
              <div className="flex items-center gap-2">
                <span className="w-12 shrink-0">旋转 ({Math.round(selectedItem.rotationY)}°)</span>
                <input
                  type="range"
                  min={0}
                  max={360}
                  step={5}
                  value={selectedItem.rotationY}
                  onChange={(e) => updateSelected({ rotationY: Number(e.target.value) })}
                  className="flex-1 cursor-pointer"
                />
              </div>
            </div>
          </div>
        )}
      </div>

      {/* 底部导入/导出 JSON */}
      <div className="px-3 py-2 border-t border-ao-hairline  flex items-center justify-between gap-2">
        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={handleExport}
            className="h-6 px-2 rounded-md bg-ao-elevated hover:bg-ao-active border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer"
          >
            <Download className="w-2.5 h-2.5" />
            <span>导出方案</span>
          </button>
          <button
            type="button"
            onClick={() => fileInputRef.current?.click()}
            className="h-6 px-2 rounded-md bg-ao-elevated hover:bg-ao-active border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer"
          >
            <Upload className="w-2.5 h-2.5" />
            <span>导入</span>
          </button>
          <input
            ref={fileInputRef}
            type="file"
            accept=".json,application/json"
            onChange={(e) => void handleImport(e)}
            className="hidden"
          />
        </div>
        {importError ? (
          <span className="text-ao-caption text-red-500 truncate">{importError}</span>
        ) : (
          <span className="text-ao-caption text-ao-muted">已自动同步落盘</span>
        )}
      </div>
    </div>
  );
};
