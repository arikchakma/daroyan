import type { Schemas } from '@daroyan/client';

import { DAY_MS, formatPercent } from '~/utils/format';

export const INTERVAL_OPTIONS = [
  { value: 30, label: '30 seconds' },
  { value: 60, label: '1 minute' },
  { value: 300, label: '5 minutes' },
  { value: 600, label: '10 minutes' },
  { value: 1800, label: '30 minutes' },
  { value: 3600, label: '1 hour' },
];

export const TIMEOUT_OPTIONS = [
  { value: 5, label: '5 seconds' },
  { value: 10, label: '10 seconds' },
  { value: 15, label: '15 seconds' },
  { value: 30, label: '30 seconds' },
];

export const RETRY_OPTIONS = [
  { value: 10, label: '10 seconds' },
  { value: 20, label: '20 seconds' },
  { value: 30, label: '30 seconds' },
  { value: 60, label: '1 minute' },
  { value: 300, label: '5 minutes' },
];

export const STREAK_OPTIONS = [1, 2, 3, 4, 5];

export function formatStreak(count: number, one: string, many: string) {
  return `${count} ${count === 1 ? one : many} in a row`;
}

export function formatEvery(secs: number) {
  if (secs < 60) {
    return `${secs}s`;
  }
  if (secs < 3600) {
    return `${secs / 60}m`;
  }
  return `${secs / 3600}h`;
}

export function formatInterval(secs: number) {
  return INTERVAL_OPTIONS.find((option) => option.value === secs)?.label ?? `${secs} seconds`;
}

export function formatUptime(ratio: number | null | undefined) {
  if (ratio === null || ratio === undefined) {
    return '—';
  }
  const percent = ratio * 100;
  return percent === 100 ? '100%' : `${Math.min(percent, 99.99).toFixed(2)}%`;
}

export function formatMs(ms: number | null | undefined) {
  if (ms === null || ms === undefined) {
    return '—';
  }
  return ms >= 1000 ? `${(ms / 1000).toFixed(ms >= 10_000 ? 0 : 1)} s` : `${Math.round(ms)} ms`;
}

export type CheckKind = 'http' | 'tcp' | 'ping' | 'dns' | 'udp';

export const PINGS = 3;

export const CHECK_KINDS: { value: CheckKind; label: string; description: string }[] = [
  { value: 'http', label: 'HTTP', description: 'Sends a request and reads the response.' },
  { value: 'tcp', label: 'TCP Port', description: 'Opens a connection to the port.' },
  { value: 'ping', label: 'Ping', description: `Sends ${PINGS} pings and reads packet loss and round trip time.` },
  { value: 'dns', label: 'DNS', description: 'Looks up a record and checks the answer.' },
  { value: 'udp', label: 'UDP', description: 'Sends a packet and waits for a reply.' },
];

export function getCheckKind(kind: string): CheckKind {
  return CHECK_KINDS.find((item) => item.value === kind)?.value ?? 'http';
}

export function getCheckTarget(check: Pick<Schemas['UptimeCheck'], 'kind' | 'method' | 'target' | 'dns_record'>) {
  switch (check.kind) {
    case 'tcp':
      return `TCP ${check.target}`;
    case 'udp':
      return `UDP ${check.target}`;
    case 'ping':
      return `Ping ${check.target}`;
    case 'dns':
      return `DNS ${check.dns_record ?? 'A'} ${check.target}`;
    default:
      return `${check.method} ${check.target}`;
  }
}

export function getExpectedResult(check: Schemas['UptimeCheck']) {
  switch (check.kind) {
    case 'tcp':
      return 'Port open';
    case 'ping':
      return 'A reply';
    case 'dns':
      return check.body_contains ? `Answer contains "${check.body_contains}"` : 'Any answer';
    case 'udp':
      return check.body_contains ? `Reply contains "${check.body_contains}"` : 'Any reply';
    default:
      return check.expected_status ? `Status ${check.expected_status}` : 'Any 2xx or 3xx';
  }
}

export function getDaysLeft(at: number | null | undefined) {
  if (!at) {
    return undefined;
  }
  return Math.floor((at - Date.now()) / DAY_MS);
}

export function formatDaysLeft(days: number | undefined) {
  if (days === undefined) {
    return '—';
  }
  if (days < 0) {
    return 'Expired';
  }
  return days === 1 ? '1 day' : `${days} days`;
}

export function formatPacketLoss(value: number | null | undefined) {
  if (value === null || value === undefined) {
    return '—';
  }

  return formatPercent(value, Number.isInteger(value) ? 0 : 1);
}

export function getPingReplies(packetLoss: number | null | undefined) {
  if (packetLoss === null || packetLoss === undefined) {
    return '';
  }

  const replies = Math.round(PINGS * (1 - packetLoss / 100));
  return `${replies} of ${PINGS} replies`;
}

const HOST_PATTERN = /^[A-Za-z0-9._-]+$/;

export function isHost(value: string) {
  return HOST_PATTERN.test(value) && /[A-Za-z0-9]/.test(value) && value.length <= 253;
}

export function isIpAddress(value: string) {
  const parts = value.split('.');
  if (parts.length === 4) {
    return parts.every((part) => /^\d{1,3}$/.test(part) && Number(part) <= 255);
  }
  if (!value.includes(':') || !/^[0-9A-Fa-f:.]+$/.test(value)) {
    return false;
  }

  try {
    new URL(`http://[${value}]`);
    return true;
  } catch {
    return false;
  }
}

function isHostPort(value: string) {
  const index = value.lastIndexOf(':');
  if (index < 1) {
    return false;
  }

  const host = value.slice(0, index);
  const port = value.slice(index + 1);
  const isPortValid = /^\d{1,5}$/.test(port) && Number(port) >= 1 && Number(port) <= 65_535;
  if (host.startsWith('[') && host.endsWith(']')) {
    return isPortValid && isIpAddress(host.slice(1, -1));
  }

  return isPortValid && (isHost(host) || isIpAddress(host));
}

export function isTargetValid(kind: CheckKind, target: string) {
  const value = target.trim();

  switch (kind) {
    case 'http':
      return /^https?:\/\/\S+$/.test(value);
    case 'tcp':
    case 'udp':
      return isHostPort(value);
    case 'ping':
      return isHost(value) || isIpAddress(value);
    case 'dns':
      return isHost(value) && !isIpAddress(value);
  }
}

export function getCheckPayload(kind: CheckKind, httpBody: string | null, payload: string) {
  if (kind === 'http') {
    return httpBody;
  }
  if (kind === 'udp') {
    return payload.trim() || null;
  }
  return null;
}

export function getExpectDescription(kind: CheckKind) {
  if (kind === 'dns') {
    return 'The check fails when the record does not resolve.';
  }
  if (kind === 'udp') {
    return 'The check fails when no reply comes back before the timeout.';
  }
  return 'The check fails when the response does not match.';
}

export function getOrigin(target: string) {
  try {
    return new URL(target.trim()).origin;
  } catch {
    return undefined;
  }
}

export function getUptime(days: Schemas['UptimeDay'][]) {
  const total = days.reduce((sum, day) => sum + day.total, 0);
  const down = days.reduce((sum, day) => sum + day.down, 0);
  return total > 0 ? (total - down) / total : null;
}

export type HeaderDraft = { id: string; name: string; value: string; isSaved: boolean };

export type AuthKind = 'none' | 'basic' | 'bearer';

export type RequestDraft = {
  headers: HeaderDraft[];
  body: string;
  authKind: AuthKind;
  username: string;
  password: string;
  token: string;
  hasSavedPassword: boolean;
  hasSavedToken: boolean;
  followRedirects: boolean;
  acceptInvalidCerts: boolean;
};

export const BODY_METHODS = ['POST', 'PUT', 'PATCH'];

export function getRequestDraft(check?: Schemas['UptimeCheck']): RequestDraft {
  const auth = check?.auth;

  return {
    headers: (check?.headers ?? []).map((header, index) => ({
      id: `saved-${index}`,
      name: header.name,
      value: '',
      isSaved: true,
    })),
    body: check?.kind === 'http' ? (check.request_body ?? '') : '',
    authKind: auth?.kind ?? 'none',
    username: auth?.kind === 'basic' ? auth.username : '',
    password: '',
    token: '',
    hasSavedPassword: auth?.kind === 'basic',
    hasSavedToken: auth?.kind === 'bearer',
    followRedirects: check?.follow_redirects ?? true,
    acceptInvalidCerts: check?.accept_invalid_certs ?? false,
  };
}

export function getUsableDraft(draft: RequestDraft, canKeepSaved: boolean): RequestDraft {
  if (canKeepSaved) {
    return draft;
  }

  return {
    ...draft,
    headers: draft.headers.map((header) => ({ ...header, isSaved: false })),
    hasSavedPassword: false,
    hasSavedToken: false,
  };
}

function getSecretValue(value: string, isSaved: boolean) {
  const trimmed = value.trim();
  if (trimmed) {
    return trimmed;
  }
  return isSaved ? null : '';
}

function getAuthBody(draft: RequestDraft): Schemas['UptimeCheckBody']['auth'] {
  if (draft.authKind === 'basic') {
    return {
      kind: 'basic',
      username: draft.username.trim(),
      password: draft.password || (draft.hasSavedPassword ? null : ''),
    };
  }
  if (draft.authKind === 'bearer') {
    return { kind: 'bearer', token: getSecretValue(draft.token, draft.hasSavedToken) };
  }
  return null;
}

export function getRequestBody(draft: RequestDraft, method: string) {
  return {
    headers: getNamedHeaders(draft).map((header) => ({
      name: header.name.trim(),
      value: getSecretValue(header.value, header.isSaved),
    })),
    auth: getAuthBody(draft),
    request_body: BODY_METHODS.includes(method) ? draft.body.trim() || null : null,
    follow_redirects: draft.followRedirects,
    accept_invalid_certs: draft.acceptInvalidCerts,
  };
}

export const MAX_HEADERS = 20;

const BLOCKED_HEADERS = ['host', 'content-length', 'transfer-encoding', 'connection', 'upgrade', 'te', 'trailer', 'keep-alive'];

function getNamedHeaders(draft: RequestDraft) {
  return draft.headers.filter((header) => header.name.trim());
}

export function isHeaderName(name: string) {
  const lower = name.trim().toLowerCase();
  if (BLOCKED_HEADERS.includes(lower) || lower.startsWith('proxy-')) {
    return false;
  }

  return /^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(lower);
}

export function isHeaderNameValid(header: HeaderDraft, draft: RequestDraft) {
  const name = header.name.trim().toLowerCase();
  if (!name) {
    return true;
  }

  const count = draft.headers.filter((item) => item.name.trim().toLowerCase() === name).length;
  const isTwiceAuthorization = name === 'authorization' && draft.authKind !== 'none';

  return isHeaderName(name) && count === 1 && !isTwiceAuthorization;
}

function isHeaderValid(header: HeaderDraft, draft: RequestDraft) {
  const hasValue = !!header.value.trim() || header.isSaved;
  return !header.name.trim() || (isHeaderNameValid(header, draft) && hasValue);
}

export function isRequestValid(draft: RequestDraft) {
  const headersValid =
    getNamedHeaders(draft).length <= MAX_HEADERS && draft.headers.every((header) => isHeaderValid(header, draft));
  if (!headersValid) {
    return false;
  }

  if (draft.authKind === 'basic') {
    const username = draft.username.trim();
    return !!username && !username.includes(':') && (!!draft.password || draft.hasSavedPassword);
  }
  if (draft.authKind === 'bearer') {
    return !!draft.token.trim() || draft.hasSavedToken;
  }
  return true;
}

