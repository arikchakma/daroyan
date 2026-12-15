import type { Schemas } from '@daroyan/client';

import { formatPercent } from '~/utils/format';
import { getTimeRanges, readTimeRange } from '~/utils/time-range';

export type Service = Schemas['Service'];
export type ServiceDetail = Schemas['ServiceDetail'];
export type ServiceEdge = Schemas['ServiceEdge'];
export type ServiceOperation = Schemas['ServiceOperation'];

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
