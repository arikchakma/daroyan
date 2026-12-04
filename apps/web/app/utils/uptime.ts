import type { Schemas } from '@daroyan/client';

import { DAY_MS } from '~/utils/format';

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

export const CHECK_KINDS: { value: CheckKind; label: string; description: string }[] = [
  { value: 'http', label: 'HTTP', description: 'Sends a request and reads the response.' },
  { value: 'tcp', label: 'TCP Port', description: 'Opens a connection to the port.' },
  { value: 'ping', label: 'Ping', description: 'Sends 3 pings and reads packet loss and round trip time.' },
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

export function formatPercent(value: number | null | undefined) {
  if (value === null || value === undefined) {
    return '—';
  }
  return `${Number(value.toFixed(1))}%`;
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
    body: check?.request_body ?? '',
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

function getSecretValue(value: string, isSaved: boolean) {
  if (value) {
    return value;
  }
  return isSaved ? null : '';
}

function getAuthBody(draft: RequestDraft): Schemas['UptimeCheckBody']['auth'] {
  if (draft.authKind === 'basic') {
    return {
      kind: 'basic',
      username: draft.username.trim(),
      password: getSecretValue(draft.password, draft.hasSavedPassword),
    };
  }
  if (draft.authKind === 'bearer') {
    return { kind: 'bearer', token: getSecretValue(draft.token, draft.hasSavedToken) };
  }
  return null;
}

export function getRequestBody(draft: RequestDraft, method: string) {
  return {
    headers: draft.headers
      .filter((header) => header.name.trim())
      .map((header) => ({ name: header.name.trim(), value: getSecretValue(header.value, header.isSaved) })),
    auth: getAuthBody(draft),
    request_body: BODY_METHODS.includes(method) ? draft.body.trim() || null : null,
    follow_redirects: draft.followRedirects,
    accept_invalid_certs: draft.acceptInvalidCerts,
  };
}

export function isHeaderName(name: string) {
  return /^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(name.trim());
}

export function isRequestValid(draft: RequestDraft) {
  const headersValid = draft.headers.every((header) => !header.name.trim() || isHeaderName(header.name));
  if (draft.authKind === 'basic') {
    return headersValid && !!draft.username.trim() && (!!draft.password || draft.hasSavedPassword);
  }
  if (draft.authKind === 'bearer') {
    return headersValid && (!!draft.token.trim() || draft.hasSavedToken);
  }
  return headersValid;
}
