export const DAY_MS = 86_400_000;
export const HOUR_MS = 3_600_000;

const pluralRules = new Intl.PluralRules('en-US');

export function pluralize(count: number, word: string, plural = `${word}s`) {
  return `${formatCount(count)} ${pluralRules.select(Math.round(count)) === 'one' ? word : plural}`;
}

export function formatUnit(count: number, unit: 'second' | 'minute' | 'hour' | 'day') {
  return new Intl.NumberFormat('en-US', { style: 'unit', unit, unitDisplay: 'long' }).format(count);
}

const BYTE_UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];

function splitBytes(bytes: number) {
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < BYTE_UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return { value, unit: BYTE_UNITS[unit] };
}

function roundForDisplay(value: number) {
  return value >= 10 || Number.isInteger(value) ? Math.round(value).toString() : value.toFixed(1);
}

export function formatBytes(bytes: number) {
  const { value, unit } = splitBytes(bytes);
  return `${roundForDisplay(value)} ${unit}`;
}

export function formatSpeed(bytesPerSecond: number) {
  return `${formatBytes(bytesPerSecond)}/s`;
}

export function formatUsedOf(used: number, total: number) {
  const { unit } = splitBytes(total);
  const divisor = 1024 ** BYTE_UNITS.indexOf(unit);
  return `${roundForDisplay(used / divisor)} of ${roundForDisplay(total / divisor)} ${unit}`;
}

export function formatPercent(value: number, digits = 0) {
  return `${value.toFixed(digits)}%`;
}

export function getPercent(used: number, total: number) {
  return total > 0 ? (used / total) * 100 : 0;
}

export function formatCount(value: number) {
  return Math.round(value).toLocaleString('en-US');
}

export function formatDuration(seconds: number) {
  const days = Math.floor(seconds / 86_400);
  const hours = Math.floor((seconds % 86_400) / 3_600);
  const minutes = Math.floor((seconds % 3_600) / 60);
  if (days > 0) {
    return `${days}d ${hours}h`;
  }
  if (hours > 0) {
    return `${hours}h ${minutes}m`;
  }
  return `${Math.max(minutes, 0)}m`;
}

const RELATIVE_FORMAT = new Intl.RelativeTimeFormat('en', { numeric: 'always' });
const DATE_FORMAT = new Intl.DateTimeFormat('en-US', { month: 'short', day: 'numeric' });
const TIME_FORMAT = new Intl.DateTimeFormat('en-GB', { hour: '2-digit', minute: '2-digit' });

export function formatRelative(value: string | number, now = Date.now()) {
  const seconds = Math.round((now - new Date(value).getTime()) / 1000);
  if (seconds < 60) {
    return RELATIVE_FORMAT.format(-Math.max(seconds, 0), 'second');
  }
  if (seconds < 3_600) {
    return RELATIVE_FORMAT.format(-Math.floor(seconds / 60), 'minute');
  }
  if (seconds < 86_400) {
    return RELATIVE_FORMAT.format(-Math.floor(seconds / 3_600), 'hour');
  }
  return DATE_FORMAT.format(new Date(value));
}

export function formatDate(value: string | number) {
  return DATE_FORMAT.format(new Date(value));
}

export function formatClock(value: number) {
  return TIME_FORMAT.format(new Date(value));
}

export function formatEventTime(value: number, now = Date.now()) {
  const isToday = new Date(value).toDateString() === new Date(now).toDateString();
  return isToday ? formatClock(value) : formatDate(value);
}

const LOG_TIME_FORMAT = new Intl.DateTimeFormat('en-US', {
  hour: 'numeric',
  minute: '2-digit',
  second: '2-digit',
});

export function formatLogTime(value: number, now = Date.now()) {
  const isToday = new Date(value).toDateString() === new Date(now).toDateString();
  return isToday ? LOG_TIME_FORMAT.format(new Date(value)) : formatDate(value);
}

export function formatLogStamp(value: number) {
  return `${formatDate(value)} ${LOG_TIME_FORMAT.format(new Date(value))}`;
}

export function formatRowTime(value: number, now = Date.now()) {
  const isToday = new Date(value).toDateString() === new Date(now).toDateString();
  return isToday ? LOG_TIME_FORMAT.format(new Date(value)) : formatLogStamp(value);
}

const LOG_CLOCK_FORMAT = new Intl.DateTimeFormat('en-GB', {
  hour: '2-digit',
  minute: '2-digit',
  second: '2-digit',
  fractionalSecondDigits: 3,
  hour12: false,
});

export function formatLogClock(value: number, now = Date.now()) {
  const clock = LOG_CLOCK_FORMAT.format(new Date(value));
  const isToday = new Date(value).toDateString() === new Date(now).toDateString();
  return isToday ? clock : `${formatDate(value)} ${clock}`;
}

export function getUnitSuffix(unit: string) {
  if (!unit) {
    return '';
  }
  if (unit.startsWith('%') || unit.startsWith('/')) {
    return unit;
  }
  return ` ${unit}`;
}

export function joinNames(names: string[]) {
  if (names.length <= 1) {
    return names[0] ?? '';
  }

  return `${names.slice(0, -1).join(', ')} and ${names.at(-1)}`;
}

export function formatLasted(span: { started_at: string; resolved_at?: string | null }) {
  const end = span.resolved_at ? Date.parse(span.resolved_at) : Date.now();
  const seconds = Math.round((end - Date.parse(span.started_at)) / 1000);

  return seconds < 60 ? `${Math.max(seconds, 0)}s` : formatDuration(seconds);
}

export function getAverage(values: (number | null | undefined)[]) {
  const present = values.filter((value): value is number => value !== null && value !== undefined);
  if (present.length === 0) {
    return null;
  }

  return present.reduce((sum, value) => sum + value, 0) / present.length;
}

export function formatDistanceLong(value: string | number, now = Date.now()) {
  const diff = new Date(value).getTime() - now;
  const totalMinutes = Math.floor(Math.abs(diff) / 60_000);
  const days = Math.floor(totalMinutes / 1_440);
  const hours = Math.floor((totalMinutes % 1_440) / 60);
  const minutes = totalMinutes % 60;

  if (totalMinutes === 0) {
    return diff > 0 ? 'in less than a minute' : 'less than a minute ago';
  }

  const parts = [
    days > 0 ? pluralize(days, 'day') : null,
    hours > 0 ? pluralize(hours, 'hour') : null,
    minutes > 0 ? pluralize(minutes, 'minute') : null,
  ].filter(Boolean);

  return diff > 0 ? `in ${parts.join(', ')}` : `${parts.join(', ')} ago`;
}

export function formatZoneLabel(value: string | number, timeZone: string) {
  const parts = new Intl.DateTimeFormat('en-US', { timeZone, timeZoneName: 'shortOffset' }).formatToParts(
    new Date(value)
  );
  const label = parts.find((part) => part.type === 'timeZoneName')?.value ?? timeZone;

  return label === 'GMT' ? 'UTC' : label;
}

export function getZoneParts(value: string | number, timeZone: string, precise = false) {
  const date = new Intl.DateTimeFormat('en-US', { timeZone, month: 'long', day: 'numeric', year: 'numeric' });
  const time = new Intl.DateTimeFormat('en-US', {
    timeZone,
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    fractionalSecondDigits: precise ? 3 : undefined,
    hour12: true,
  });

  return { date: date.format(new Date(value)), time: time.format(new Date(value)) };
}
