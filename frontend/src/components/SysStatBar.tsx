import type { LucideIcon } from 'lucide-react';
import { Cpu, HardDrive, MemoryStick, Network } from 'lucide-react';
import { Tooltip } from '@astryxdesign/core/Tooltip';
import type { ReactNode } from 'react';
import { useSysStats } from '../hooks/useSysStats';
import type { ChromePalette } from '../lib/chrome-colors';
import { mix, withAlpha } from '../lib/chrome-colors';
import { readableColor } from '../lib/astryx-theme';
import { CONNECTION_STATE_LABEL } from '../lib/connectionState';

interface Props {
  c: ChromePalette;
  /** The rail: each stat's icon over a small bar. */
  collapsed: boolean;
  animations: boolean;
}

// base03 (fgMuted) is a comment color and too faint for live values.
const VALUE_COLOR = 'var(--color-text-secondary)';

const NETWORK_SATURATION_FLOOR_BPS = 1_000;
const NETWORK_FULL_SATURATION_BPS = 10_000_000;

/**
 * Map bytes/s onto a perceptual 0–1 saturation scale. Network rates span many
 * orders of magnitude, so a logarithmic curve keeps light interactive traffic
 * visible while reserving full color for sustained transfers.
 */
function networkSaturation(bytesPerSecond: number): number {
  if (!Number.isFinite(bytesPerSecond) || bytesPerSecond <= 0) return 0;
  return Math.min(
    1,
    Math.log1p(bytesPerSecond / NETWORK_SATURATION_FLOOR_BPS) /
      Math.log1p(NETWORK_FULL_SATURATION_BPS / NETWORK_SATURATION_FLOOR_BPS),
  );
}

function fmtBytes(bytes: number): string {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)}G`;
  if (bytes >= 1e6) return `${(bytes / 1e6).toFixed(0)}M`;
  if (bytes >= 1e3) return `${(bytes / 1e3).toFixed(0)}K`;
  return `${bytes}B`;
}

function fmtPct(used: number, total: number): string {
  if (!total) return '0%';
  return `${Math.round((used / total) * 100)}%`;
}

// Non-text contrast for chart marks (WCAG 1.4.11), so critical bars stay
// visible whatever the palette's red.
const MARK_CONTRAST = 3;

/** The stat icons' size, which the Tailscale row's glyph matches. */
export const ICON_SIZE = 13;
/** Rows' meter height, and the rail's. */
const BAR_H = 4;
const CPU_H = 12;
/** The rail's bars under the icons. */
const RAIL_BAR_W = 24;

/** Load color: accent → warn → danger, as a CPU core's bar. */
function loadColor(c: ChromePalette, pct: number): string {
  const danger = readableColor(c.danger, c.bodyBg, MARK_CONTRAST);
  const t = Math.min(1, pct / 100);
  return t < 0.6 ? mix(c.accent, c.warn, t / 0.6) : mix(c.warn, danger, (t - 0.6) / 0.4);
}

/** Usage color: accent, warn past 65%, danger past 85%. */
function usageColor(c: ChromePalette, fraction: number): string {
  return fraction > 0.85
    ? readableColor(c.danger, mix(c.bodyBg, c.fgDim, 0.2), MARK_CONTRAST)
    : fraction > 0.65
      ? c.warn
      : c.accent;
}

/** Most bars the expanded plot draws; more cores share bars, each their average. */
const MAX_CPU_BARS = 48;

/** Per-core loads, averaged into at most `MAX_CPU_BARS` bars. */
function cpuBars(cpu: number[]): number[] {
  if (cpu.length <= MAX_CPU_BARS) return cpu;
  const per = Math.ceil(cpu.length / MAX_CPU_BARS);
  const bars: number[] = [];
  for (let i = 0; i < cpu.length; i += per) {
    const group = cpu.slice(i, i + per);
    bars.push(group.reduce((a, b) => a + b, 0) / group.length);
  }
  return bars;
}

function CpuBars({ cpu, c }: { cpu: number[]; c: ChromePalette }) {
  const bars = cpuBars(cpu);
  return (
    // Columns share the row, as wide as the meters below; each is a track its load fills.
    <div
      data-cpu-plot
      style={{
        display: 'flex',
        // Even dense columns keep a gap, so equal loads don't merge into one strip.
        gap: '1px',
        height: `${CPU_H}px`,
        flex: 1,
        minWidth: 0,
        overflow: 'hidden',
      }}
    >
      {bars.map((pct, i) => {
        const t = Math.min(1, Math.max(0, pct / 100));
        return (
          <div
            key={i}
            style={{
              display: 'flex',
              alignItems: 'flex-end',
              flex: '1 1 0',
              minWidth: 0,
              background: withAlpha(c.fgDim, 0.2),
              borderRadius: '1px',
              overflow: 'hidden',
            }}
          >
            <div
              style={{
                width: '100%',
                height: `${Math.max(1, Math.round(CPU_H * t))}px`,
                background: loadColor(c, pct),
              }}
            />
          </div>
        );
      })}
    </div>
  );
}

/** A horizontal meter, `fraction` full. */
function Bar({ fraction, color, c, width }: { fraction: number; color: string; c: ChromePalette; width?: number }) {
  return (
    <div
      aria-hidden
      style={{
        position: 'relative',
        flex: width ? undefined : 1,
        width: width ? `${width}px` : undefined,
        minWidth: 0,
        height: `${BAR_H}px`,
        background: withAlpha(c.fgDim, 0.2),
        borderRadius: '2px',
        overflow: 'hidden',
      }}
    >
      <div
        style={{
          position: 'absolute',
          insetBlock: 0,
          insetInlineStart: 0,
          width: `${Math.round(Math.min(1, Math.max(0, fraction)) * 100)}%`,
          background: color,
          borderRadius: '2px',
        }}
      />
    </div>
  );
}

function StatIcon({ icon: StatIconType, c }: { icon: LucideIcon; c: ChromePalette }) {
  return (
    <span aria-hidden style={{ display: 'flex', color: c.fgMuted, flexShrink: 0 }}>
      <StatIconType size={ICON_SIZE} />
    </span>
  );
}

function Value({ children }: { children: ReactNode }) {
  return (
    <span
      aria-hidden
      style={{ color: VALUE_COLOR, minWidth: '4ch', textAlign: 'end', fontVariantNumeric: 'tabular-nums' }}
    >
      {children}
    </span>
  );
}

/** One stat: a row beside the icon, or on the rail, a small bar under it. */
function Stat({ collapsed, children }: { collapsed: boolean; children: ReactNode }) {
  return (
    <div
      style={
        collapsed
          ? { display: 'flex', flexDirection: 'column', alignItems: 'center', gap: '3px', paddingBlock: '2px' }
          : { display: 'flex', alignItems: 'center', gap: '8px', minHeight: '18px' }
      }
    >
      {children}
    </div>
  );
}

interface UsageMeterProps {
  icon: LucideIcon;
  label: string;
  used: number;
  total: number;
  /** Spoken and shown on hover, e.g. "3.1G of 16.0G used". */
  detail: string;
  c: ChromePalette;
  collapsed: boolean;
}

function UsageMeter({ icon, label, used, total, detail, c, collapsed }: UsageMeterProps) {
  const fraction = total ? Math.min(1, used / total) : 0;
  const percent = fmtPct(used, total);
  return (
    <Tooltip content={`${label}: ${percent}, ${detail}`} placement="end">
      <div
        role="meter"
        aria-label={label}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.round(fraction * 100)}
        aria-valuetext={`${percent}, ${detail}`}
      >
        <Stat collapsed={collapsed}>
          <StatIcon icon={icon} c={c} />
          <Bar fraction={fraction} color={usageColor(c, fraction)} c={c} width={collapsed ? RAIL_BAR_W : undefined} />
          {!collapsed && <Value>{percent}</Value>}
        </Stat>
      </div>
    </Tooltip>
  );
}

function Arrow({ children, color, saturation }: { children: ReactNode; color: string; saturation: number }) {
  return (
    <span aria-hidden style={{ color, filter: `saturate(${saturation})`, transition: 'filter 200ms ease-out' }}>
      {children}
    </span>
  );
}

/** The server's CPU, memory, disk, and network, in the side nav above its footer icons. */
export function SysStatBar({ c, collapsed, animations }: Props) {
  const { stats, state } = useSysStats();

  if (!stats) {
    return (
      <div
        role="status"
        data-sys-stats
        className={state !== 'connected' && animations ? 'animate-pulse' : undefined}
        style={{ color: c.fgDim, textAlign: collapsed ? 'center' : undefined }}
      >
        {state === 'connected' || collapsed ? '—' : CONNECTION_STATE_LABEL[state]}
      </div>
    );
  }

  const cpuAverage = Math.round(stats.cpu.reduce((a, b) => a + b, 0) / Math.max(1, stats.cpu.length));
  const cpuBusiest = Math.round(Math.max(0, ...stats.cpu));
  const cpuDetail =
    stats.cpu.length === 1
      ? `CPU: ${cpuAverage}%`
      : `CPU: ${cpuAverage}% average across ${stats.cpu.length} cores, busiest ${cpuBusiest}%`;
  const netDetail = `Network: ↓ ${fmtBytes(stats.net_rx)}/s received, ↑ ${fmtBytes(stats.net_tx)}/s sent`;
  const down = (
    <Arrow color={c.accent} saturation={networkSaturation(stats.net_rx)}>
      ↓
    </Arrow>
  );
  const up = (
    <Arrow color={c.warn} saturation={networkSaturation(stats.net_tx)}>
      ↑
    </Arrow>
  );

  return (
    <div
      data-sys-stats
      style={{
        display: 'flex',
        flexDirection: 'column',
        gap: collapsed ? '6px' : '4px',
        fontSize: '12px',
        lineHeight: 1.2,
      }}
    >
      <Tooltip content={cpuDetail} placement="end">
        <div role="img" aria-label={cpuDetail}>
          <Stat collapsed={collapsed}>
            <StatIcon icon={Cpu} c={c} />
            {collapsed ? (
              <Bar fraction={cpuAverage / 100} color={loadColor(c, cpuAverage)} c={c} width={RAIL_BAR_W} />
            ) : (
              <>
                <CpuBars cpu={stats.cpu} c={c} />
                {/* A flex item, as the meters' values are, so its min width applies. */}
                <span data-cpu-average style={{ display: 'flex' }}>
                  <Value>{cpuAverage}%</Value>
                </span>
              </>
            )}
          </Stat>
        </div>
      </Tooltip>
      <UsageMeter
        icon={MemoryStick}
        label="Memory"
        used={stats.mem_used}
        total={stats.mem_total}
        detail={`${fmtBytes(stats.mem_used)} of ${fmtBytes(stats.mem_total)} used`}
        c={c}
        collapsed={collapsed}
      />
      {stats.disk && (
        <UsageMeter
          icon={HardDrive}
          label="Server home volume"
          used={stats.disk.total - stats.disk.available}
          total={stats.disk.total}
          detail={`${fmtBytes(stats.disk.available)} free of ${fmtBytes(stats.disk.total)}`}
          c={c}
          collapsed={collapsed}
        />
      )}
      <Tooltip content={netDetail} placement="end">
        <div role="img" aria-label={netDetail}>
          <Stat collapsed={collapsed}>
            <StatIcon icon={Network} c={c} />
            {collapsed ? (
              <span style={{ display: 'flex', gap: '2px', fontSize: '10px' }}>
                {down}
                {up}
              </span>
            ) : (
              <span style={{ display: 'flex', flex: 1, justifyContent: 'space-between', gap: '8px' }}>
                <span style={{ display: 'flex', gap: '2px' }}>
                  {down}
                  <Value>{fmtBytes(stats.net_rx)}</Value>
                </span>
                <span style={{ display: 'flex', gap: '2px' }}>
                  {up}
                  <Value>{fmtBytes(stats.net_tx)}</Value>
                </span>
              </span>
            )}
          </Stat>
        </div>
      </Tooltip>
    </div>
  );
}
