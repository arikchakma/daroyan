import { useLayoutEffect, useRef, useState } from 'react';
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

const MIN_NODE_WIDTH = 152;
const MAX_NODE_WIDTH = 232;
const NODE_HEIGHT = 64;
const GAP_X = 72;
const GAP_Y = 20;
const PADDING = 32;

type ServiceMapProps = {
  services: Service[];
  edges: ServiceEdge[];
  rangeMs: number;
  range: string | null;
  highlight?: string;
};

function getX(column: number, nodeWidth: number) {
  return PADDING + column * (nodeWidth + GAP_X);
}

function getY(row: number) {
  return PADDING + row * (NODE_HEIGHT + GAP_Y);
}

function getEdgePath(from: MapNode, to: MapNode, lane: number, nodeWidth: number) {
  const start = getX(from.column, nodeWidth) + nodeWidth;

  return getElbowPath(
    start,
    getY(from.row) + NODE_HEIGHT / 2,
    getX(to.column, nodeWidth) - 2,
    getY(to.row) + NODE_HEIGHT / 2,
    start + lane
  );
}

function getNodeWidth(available: number, columns: number) {
  const fit = (available - PADDING * 2 - Math.max(columns - 1, 0) * GAP_X) / Math.max(columns, 1);
  return Math.min(MAX_NODE_WIDTH, Math.max(MIN_NODE_WIDTH, Math.floor(fit)));
}

function getLanes(nodes: MapNode[], sources: Set<string>) {
  const columns = new Map<number, MapNode[]>();
  for (const node of nodes) {
    if (sources.has(node.id)) {
      columns.set(node.column, [...(columns.get(node.column) ?? []), node]);
    }
  }

  const lanes = new Map<string, number>();
  for (const members of columns.values()) {
    const step = GAP_X / (members.length + 1);
    members
      .sort((a, b) => b.row - a.row)
      .forEach((node, index) => lanes.set(node.id, step * (index + 1)));
  }

  return lanes;
}

type MapCardProps = {
  node: MapNode;
  rangeMs: number;
  range: string | null;
  isDimmed: boolean;
  nodeWidth: number;
};

function MapCard(props: MapCardProps) {
  const { node, rangeMs, range, isDimmed, nodeWidth } = props;

  const isService = node.kind === 'service';
  const detail = node.hasStats
    ? `${formatRate(node.requests, rangeMs)} · ${formatErrorPercent(node.errors, node.requests)}`
    : getNodeKindLabel(node.kind);
  const content = (
    <span className="flex h-full flex-col justify-center gap-1 px-3.5">
      <span className="flex min-w-0 items-center gap-2">
        {isService ? (
          <span className="size-1.5 shrink-0 rounded-full" style={{ backgroundColor: getServiceColor(node.name) }} />
        ) : (
          <Icon name={node.kind === 'database' ? 'database' : 'globe'} className="size-3.5 shrink-0 text-icon-secondary" />
        )}
        <span className="truncate text-body font-medium text-text-primary">{node.name}</span>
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
    'absolute rounded-xl border border-border-ring bg-surface-default shadow-card transition-opacity',
    isDimmed && 'opacity-40'
  );
  const style = { left: getX(node.column, nodeWidth), top: getY(node.row), width: nodeWidth, height: NODE_HEIGHT };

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

  const rootRef = useRef<HTMLDivElement>(null);
  const [available, setAvailable] = useState(0);

  useLayoutEffect(() => {
    const root = rootRef.current;
    if (!root) {
      return;
    }

    const observer = new ResizeObserver(() => setAvailable(root.clientWidth));
    observer.observe(root);
    return () => observer.disconnect();
  }, []);

  const layout = getMapLayout(services, edges);
  const byId = new Map(layout.nodes.map((node) => [node.id, node]));
  const nodeWidth = getNodeWidth(available, layout.columns);
  const width = PADDING * 2 + layout.columns * nodeWidth + Math.max(layout.columns - 1, 0) * GAP_X;
  const height = PADDING * 2 + layout.rows * NODE_HEIGHT + Math.max(layout.rows - 1, 0) * GAP_Y;
  const lanes = getLanes(layout.nodes, new Set(layout.edges.map((edge) => edge.from)));
  const linked = new Set(
    highlight ? layout.edges.filter((edge) => edge.from === highlight || edge.to === highlight).flatMap((edge) => [edge.from, edge.to]) : []
  );

  const ordered = [...layout.edges].sort(
    (a, b) => Number(isErrorRateHigh(b.errors, b.requests)) - Number(isErrorRateHigh(a.errors, a.requests))
  );

  return (
    <div ref={rootRef} className="overflow-auto">
      {layout.nodes.length === 0 && (
        <p className="px-4 py-3 text-body text-text-secondary">No calls between services in this range.</p>
      )}
      {layout.nodes.length > 0 && available > 0 && (
        <div className="relative mx-auto" style={{ width, height }}>
          <svg width={width} height={height} className="absolute inset-0" aria-hidden="true">
            <defs>
              <marker
                id="service-map-arrow"
                viewBox="0 0 10 10"
                refX="9"
                refY="5"
                markerWidth="10"
                markerHeight="10"
                markerUnits="userSpaceOnUse"
                orient="auto"
              >
                <path d="M 4 1 L 8.5 5 L 4 9" fill="none" stroke="context-stroke" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
              </marker>
            </defs>
            {ordered.map((edge) => {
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
                  d={getEdgePath(from, to, lanes.get(from.id) ?? GAP_X / 2, nodeWidth)}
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
              nodeWidth={nodeWidth}
            />
          ))}
        </div>
      )}
    </div>
  );
}
