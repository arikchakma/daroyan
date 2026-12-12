import type { Schemas } from '@daroyan/client';

import { formatPercent } from '~/utils/format';
import { getTimeRanges, readTimeRange } from '~/utils/time-range';

export type Service = Schemas['Service'];
export type ServiceDetail = Schemas['ServiceDetail'];
export type ServiceEdge = Schemas['ServiceEdge'];
export type ServiceOperation = Schemas['ServiceOperation'];
export type NodeKind = ServiceEdge['callee_kind'];

export const SERVICE_RANGES = getTimeRanges(['1h', '6h', '24h', '7d']);

const MINUTE_MS = 60_000;
const HIGH_ERROR_PERCENT = 5;
const IDLE_MS = 15 * MINUTE_MS;
const LIST_POINTS = 48;
const TRAFFIC_BARS = 24;

export function readServiceRange(value: string | null) {
  return readTimeRange(SERVICE_RANGES, value);
}

export function getServiceLink(service: string, range?: string | null) {
  const path = `/services/${encodeURIComponent(service)}`;
  return range ? `${path}?range=${range}` : path;
}

export function getServiceTracesLink(service: string) {
  return `/traces?${new URLSearchParams({ service })}`;
}

export function getServiceIssuesLink(service: string) {
  return `/issues?${new URLSearchParams({ service })}`;
}

export function getServiceAlertLink(service: string) {
  return `/alerts/new?${new URLSearchParams({ traceService: service })}`;
}

export function formatRate(requests: number, rangeMs: number) {
  const perMinute = requests / Math.max(rangeMs / MINUTE_MS, 1);
  if (requests === 0) {
    return '0/min';
  }
  if (perMinute >= 10) {
    return `${Math.round(perMinute).toLocaleString('en-US')}/min`;
  }
  if (perMinute >= 0.1) {
    return `${perMinute.toFixed(1).replace(/\.0$/, '')}/min`;
  }
  return '<0.1/min';
}

export function getErrorPercent(errors: number, requests: number) {
  return requests > 0 ? (errors / requests) * 100 : null;
}

export function formatErrorPercent(errors: number, requests: number) {
  const percent = getErrorPercent(errors, requests);
  if (percent === null) {
    return '—';
  }
  if (percent > 0 && percent < 0.1) {
    return '<0.1%';
  }
  return formatPercent(percent, percent >= 10 || Number.isInteger(percent) ? 0 : 1);
}

export function isErrorRateHigh(errors: number, requests: number) {
  return (getErrorPercent(errors, requests) ?? 0) >= HIGH_ERROR_PERCENT;
}

export type ServiceStatus = 'healthy' | 'errors' | 'idle';

export function getServiceStatus(service: Service, now = Date.now()): ServiceStatus {
  if (now - service.last_seen_at > IDLE_MS) {
    return 'idle';
  }
  if (isErrorRateHigh(service.errors, service.requests)) {
    return 'errors';
  }
  return 'healthy';
}

export type TrafficBucket = { at: number; durationMs: number; requests: number; errors: number };

export function getTrafficBuckets(service: Service, rangeMs: number, now = Date.now()) {
  if (service.points.length === 0) {
    return [];
  }

  const slotMs = Math.max(Math.ceil(rangeMs / (LIST_POINTS * MINUTE_MS)), 1) * MINUTE_MS;
  const start = Math.ceil((now - rangeMs) / slotMs) * slotMs;
  const latest = Math.max(...service.points.map((point) => point.at));
  const end = latest + slotMs > now ? latest - slotMs : latest;
  const byAt = new Map(service.points.map((point) => [point.at, point]));

  const slots: TrafficBucket[] = [];
  for (let at = start; at <= end; at += slotMs) {
    const point = byAt.get(at);
    slots.push({ at, durationMs: slotMs, requests: point?.requests ?? 0, errors: point?.errors ?? 0 });
  }

  const size = Math.ceil(slots.length / TRAFFIC_BARS);
  const buckets: TrafficBucket[] = [];
  for (let index = 0; index < slots.length; index += size) {
    const group = slots.slice(index, index + size);
    buckets.push({
      at: group[0].at,
      durationMs: group.length * slotMs,
      requests: group.reduce((sum, slot) => sum + slot.requests, 0),
      errors: group.reduce((sum, slot) => sum + slot.errors, 0),
    });
  }
  return buckets;
}

export function getNodeKindLabel(kind: NodeKind) {
  if (kind === 'database') {
    return 'Database';
  }
  if (kind === 'external') {
    return 'External';
  }
  return 'Service';
}

export function getElbowPath(x1: number, y1: number, x2: number, y2: number, mid = (x1 + x2) / 2) {
  if (Math.abs(y2 - y1) < 1) {
    return `M ${x1} ${y1} H ${x2}`;
  }

  const direction = Math.sign(y2 - y1);
  const radius = Math.min(10, Math.abs(y2 - y1) / 2, mid - x1, x2 - mid);
  return [
    `M ${x1} ${y1}`,
    `H ${mid - radius}`,
    `Q ${mid} ${y1} ${mid} ${y1 + direction * radius}`,
    `V ${y2 - direction * radius}`,
    `Q ${mid} ${y2} ${mid + radius} ${y2}`,
    `H ${x2}`,
  ].join(' ');
}

export type MapNode = {
  id: string;
  name: string;
  kind: NodeKind;
  requests: number;
  errors: number;
  hasStats: boolean;
  column: number;
  row: number;
};

export type MapLayout = {
  nodes: MapNode[];
  edges: (ServiceEdge & { from: string; to: string })[];
  columns: number;
  rows: number;
};

function getKindOrder(kind: NodeKind) {
  if (kind === 'service') {
    return 0;
  }
  return kind === 'database' ? 1 : 2;
}

export function getMapLayout(services: Service[], edges: ServiceEdge[]): MapLayout {
  const nodes = new Map<string, Omit<MapNode, 'column' | 'row'>>();
  for (const service of services) {
    nodes.set(service.service, {
      id: service.service,
      name: service.service,
      kind: 'service',
      requests: service.requests,
      errors: service.errors,
      hasStats: true,
    });
  }

  const calls = edges
    .filter((edge) => edge.callee_kind === 'service' && edge.callee !== edge.caller)
    .map((edge) => ({ ...edge, from: edge.caller, to: edge.callee }));
  for (const call of calls) {
    for (const name of [call.from, call.to]) {
      if (!nodes.has(name)) {
        nodes.set(name, { id: name, name, kind: 'service', requests: 0, errors: 0, hasStats: false });
      }
    }
  }

  const depth = new Map([...nodes.keys()].map((id) => [id, 0]));
  for (let pass = 0; pass < nodes.size; pass += 1) {
    let isChanged = false;
    for (const call of calls) {
      const next = Math.min((depth.get(call.from) ?? 0) + 1, nodes.size);
      if (next > (depth.get(call.to) ?? 0)) {
        depth.set(call.to, next);
        isChanged = true;
      }
    }
    if (!isChanged) {
      break;
    }
  }

  const uses = edges
    .filter((edge) => edge.callee_kind !== 'service')
    .map((edge) => {
      const column = (depth.get(edge.caller) ?? 0) + 1;
      return { ...edge, from: edge.caller, to: `${edge.callee_kind}:${edge.callee}:${column}`, column };
    });
  for (const use of uses) {
    const node = nodes.get(use.to);
    nodes.set(use.to, {
      id: use.to,
      name: use.callee,
      kind: use.callee_kind,
      requests: (node?.requests ?? 0) + use.requests,
      errors: (node?.errors ?? 0) + use.errors,
      hasStats: false,
    });
    depth.set(use.to, Math.max(depth.get(use.to) ?? 0, use.column));
  }
  const links = [...calls, ...uses];

  const usedColumns = [...new Set([...depth.values()])].sort((a, b) => a - b);
  const parents = new Map<string, string[]>();
  for (const link of links) {
    parents.set(link.to, [...(parents.get(link.to) ?? []), link.from]);
  }

  const rows = new Map<string, number>();
  const getTarget = (id: string) => {
    const above = (parents.get(id) ?? []).map((parent) => rows.get(parent)).filter((row) => row !== undefined);
    return above.length > 0 ? above.reduce((sum, row) => sum + row, 0) / above.length : 0;
  };

  const placed: MapNode[] = [];
  usedColumns.forEach((level, column) => {
    const members = [...nodes.values()]
      .filter((node) => depth.get(node.id) === level)
      .sort(
        (a, b) =>
          getTarget(a.id) - getTarget(b.id) ||
          getKindOrder(a.kind) - getKindOrder(b.kind) ||
          a.name.localeCompare(b.name)
      );

    let next = 0;
    for (const node of members) {
      const row = Math.max(next, Math.round(getTarget(node.id)));
      rows.set(node.id, row);
      placed.push({ ...node, column, row });
      next = row + 1;
    }
  });

  return {
    nodes: placed,
    edges: links,
    columns: usedColumns.length,
    rows: Math.max(0, ...placed.map((node) => node.row + 1)),
  };
}
