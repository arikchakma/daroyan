import { Link } from 'react-router';

import { Icon } from '~/components/icons/icon';
import { cn } from '~/utils/classname';
import {
  formatErrorPercent,
  formatRate,
  getElbowPath,
  getMapLayout,
  getNodeKindLabel,
  getServiceLink,
  isErrorRateHigh,
} from '~/utils/services';
import type { MapNode, Service, ServiceEdge } from '~/utils/services';
import { formatMicros, getServiceColor } from '~/utils/traces';

const NODE_WIDTH = 184;
const NODE_HEIGHT = 62;
const GAP_X = 64;
const GAP_Y = 16;
const PADDING = 24;

type ServiceMapProps = {
  services: Service[];
  edges: ServiceEdge[];
  rangeMs: number;
  range: string | null;
  highlight?: string;
};

function getX(column: number) {
  return PADDING + column * (NODE_WIDTH + GAP_X);
}

function getY(row: number) {
  return PADDING + row * (NODE_HEIGHT + GAP_Y);
}

function getEdgePath(from: MapNode, to: MapNode) {
  return getElbowPath(
    getX(from.column) + NODE_WIDTH,
    getY(from.row) + NODE_HEIGHT / 2,
    getX(to.column) - 2,
    getY(to.row) + NODE_HEIGHT / 2
  );
}

type MapCardProps = {
  node: MapNode;
  rangeMs: number;
  range: string | null;
  isDimmed: boolean;
};

function MapCard(props: MapCardProps) {
  const { node, rangeMs, range, isDimmed } = props;

  const isService = node.kind === 'service';
  const detail = node.hasStats
    ? `${formatRate(node.requests, rangeMs)} · ${formatErrorPercent(node.errors, node.requests)}`
    : getNodeKindLabel(node.kind);
  const content = (
    <span className="flex h-full flex-col justify-center gap-0.5 rounded-lg border border-border-ring bg-surface-default px-3 shadow-card">
      <span className="flex min-w-0 items-center gap-2">
        {isService ? (
          <span className="size-1.5 shrink-0 rounded-full" style={{ backgroundColor: getServiceColor(node.name) }} />
        ) : (
          <Icon name={node.kind === 'database' ? 'database' : 'globe'} className="size-3.5 shrink-0 text-icon-secondary" />
        )}
        <span className="truncate text-caption font-medium text-text-primary">{node.name}</span>
      </span>
      <span
        className={cn(
          'truncate text-caption text-text-tertiary tabular-nums',
          node.hasStats && isErrorRateHigh(node.errors, node.requests) && 'text-tone-critical-fg'
        )}
      >
        {detail}
      </span>
    </span>
  );
  const className = cn(
    'absolute rounded-xl border border-border-ring bg-surface-canvas p-0.75 transition-opacity',
    isDimmed && 'opacity-40'
  );
  const style = { left: getX(node.column), top: getY(node.row), width: NODE_WIDTH, height: NODE_HEIGHT };

  if (!isService) {
    return (
      <div className={className} style={style}>
        {content}
      </div>
    );
  }
  return (
    <Link
      to={getServiceLink(node.name, range)}
      className={cn(className, 'outline-none hover:border-border-strong focus-visible:ring-2 focus-visible:ring-text-link/40')}
      style={style}
    >
      {content}
    </Link>
  );
}

export function ServiceMap(props: ServiceMapProps) {
  const { services, edges, rangeMs, range, highlight } = props;

  const layout = getMapLayout(services, edges);
  const byId = new Map(layout.nodes.map((node) => [node.id, node]));
  const width = PADDING * 2 + layout.columns * NODE_WIDTH + Math.max(layout.columns - 1, 0) * GAP_X;
  const height = PADDING * 2 + layout.rows * NODE_HEIGHT + Math.max(layout.rows - 1, 0) * GAP_Y;
  const linked = new Set(
    highlight ? layout.edges.filter((edge) => edge.from === highlight || edge.to === highlight).flatMap((edge) => [edge.from, edge.to]) : []
  );

  if (layout.nodes.length === 0) {
    return <p className="px-4 py-3 text-body text-text-secondary">No calls between services in this range.</p>;
  }

  return (
    <div className="overflow-auto">
      <div className="relative" style={{ width, height }}>
        <svg width={width} height={height} className="absolute inset-0" aria-hidden="true">
          <defs>
            <marker id="service-map-arrow" viewBox="0 0 8 8" refX="6" refY="4" markerWidth="7" markerHeight="7" orient="auto">
              <path d="M 0 0.5 L 7 4 L 0 7.5 Z" fill="context-stroke" />
            </marker>
          </defs>
          {layout.edges.map((edge) => {
            const from = byId.get(edge.from);
            const to = byId.get(edge.to);
            if (!from || !to) {
              return null;
            }

            const isHigh = isErrorRateHigh(edge.errors, edge.requests);
            const isDimmed = !!highlight && edge.from !== highlight && edge.to !== highlight;
            return (
              <path
                key={`${edge.from}-${edge.to}`}
                d={getEdgePath(from, to)}
                fill="none"
                strokeWidth="1.5"
                markerEnd="url(#service-map-arrow)"
                className={cn(
                  isHigh ? 'stroke-tone-critical-fg' : 'stroke-text-tertiary',
                  isDimmed && 'opacity-30'
                )}
              >
                <title>
                  {`${from.name} → ${to.name}: ${formatRate(edge.requests, rangeMs)}, ${formatErrorPercent(edge.errors, edge.requests)} errors, p95 ${formatMicros(edge.p95_us)}`}
                </title>
              </path>
            );
          })}
        </svg>
        {layout.nodes.map((node) => (
          <MapCard
            key={node.id}
            node={node}
            rangeMs={rangeMs}
            range={range}
            isDimmed={!!highlight && node.id !== highlight && !linked.has(node.id)}
          />
        ))}
      </div>
    </div>
  );
}
