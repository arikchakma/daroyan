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

export function getNodeKindLabel(kind: NodeKind) {
  if (kind === 'database') {
    return 'Database';
  }
  if (kind === 'external') {
    return 'External';
  }
  return 'Service';
}

export function getElbowPath(x1: number, y1: number, x2: number, y2: number) {
  if (Math.abs(y2 - y1) < 1) {
    return `M ${x1} ${y1} H ${x2}`;
  }

  const mid = (x1 + x2) / 2;
  const direction = Math.sign(y2 - y1);
  const radius = Math.min(10, Math.abs(y2 - y1) / 2, Math.abs(x2 - x1) / 2);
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

  const sorted = [...nodes.values()].sort(
    (a, b) =>
      (depth.get(a.id) ?? 0) - (depth.get(b.id) ?? 0) ||
      getKindOrder(a.kind) - getKindOrder(b.kind) ||
      a.name.localeCompare(b.name)
  );
  const usedColumns = [...new Set(sorted.map((node) => depth.get(node.id) ?? 0))];
  const rowsByColumn = new Map<number, number>();
  const placed = sorted.map((node) => {
    const column = usedColumns.indexOf(depth.get(node.id) ?? 0);
    const row = rowsByColumn.get(column) ?? 0;
    rowsByColumn.set(column, row + 1);
    return { ...node, column, row };
  });

  return {
    nodes: placed,
    edges: links,
    columns: usedColumns.length,
    rows: Math.max(0, ...rowsByColumn.values()),
  };
}
