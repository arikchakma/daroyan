import type { Schemas } from '@daroyan/client';

import type { ChartSeries } from '~/components/servers/metric-chart';
import { formatBytes, formatPercent, getPercent } from '~/utils/format';
import { getSeriesColor } from '~/utils/metrics';

export const CHARTED_CONTAINERS = 4;
export const OTHER_CONTAINERS = 'Other';
const SHOWN_NAMES = 2;

type ContainerGroup = Schemas['ContainerGroup'];
type ContainerPoint = Schemas['ContainerPoint'];

export function getContainerColor(index: number) {
  if (index < 0 || index >= CHARTED_CONTAINERS) {
    return 'var(--color-chart-other)';
  }

  return getSeriesColor(index);
}

export function getChartedGroups(groups: ContainerGroup[]) {
  return groups.slice(0, CHARTED_CONTAINERS).map((group) => group.group);
}

export function hasOtherContainers(points: ContainerPoint[], charted: string[]) {
  return points.some((point) => !charted.includes(point.group));
}

function getTimes(points: ContainerPoint[]) {
  return [...new Set(points.map((point) => point.at))].sort((left, right) => left - right);
}

export function getContainerSeries(
  points: ContainerPoint[],
  charted: string[],
  hasOther: boolean,
  read: (point: ContainerPoint) => number
) {
  const times = getTimes(points);
  const positions = new Map(times.map((at, index) => [at, index]));
  const labels = [...charted, OTHER_CONTAINERS];
  const lines = new Map(labels.map((label) => [label, times.map(() => 0)]));

  for (const point of points) {
    const label = charted.includes(point.group) ? point.group : OTHER_CONTAINERS;
    const values = lines.get(label);
    const position = positions.get(point.at);
    if (values && position !== undefined) {
      values[position] += read(point);
    }
  }

  const series: ChartSeries[] = labels
    .filter((label) => label !== OTHER_CONTAINERS || hasOther)
    .map((label) => ({ label, values: lines.get(label) ?? [], color: getContainerColor(charted.indexOf(label)) }));

  return { times, series };
}

export function getStackedTotals(series: ChartSeries[]) {
  const length = Math.max(0, ...series.map((line) => line.values.length));

  return Array.from({ length }, (_, index) =>
    series.reduce((total, line) => total + (line.values[index] ?? 0), 0)
  );
}

export function getGroupValues(points: ContainerPoint[]) {
  const times = getTimes(points);
  const positions = new Map(times.map((at, index) => [at, index]));
  const values = new Map<string, { cpu: number[]; memory: number[] }>();

  for (const point of points) {
    const position = positions.get(point.at);
    if (position === undefined) {
      continue;
    }

    const group = values.get(point.group) ?? { cpu: times.map(() => 0), memory: times.map(() => 0) };
    group.cpu[position] = point.cpu;
    group.memory[position] = point.mem_used;
    values.set(point.group, group);
  }

  return values;
}

export function getContainerSourceLabel(source: ContainerGroup['source']) {
  if (source === 'compose') {
    return 'Compose';
  }
  if (source === 'kamal') {
    return 'Kamal';
  }

  return undefined;
}

export function getContainerSubtitle(group: ContainerGroup) {
  const shown = group.names.slice(0, SHOWN_NAMES).join(', ');
  const hidden = group.names.length - SHOWN_NAMES;
  const names = hidden > 0 ? `${shown} and ${hidden} more` : shown;

  return [names, getContainerSourceLabel(group.source)].filter(Boolean).join(' · ');
}

export function getContainerCount(groups: ContainerGroup[]) {
  const count = groups.reduce((total, group) => total + group.names.length, 0);

  return `${count} running`;
}

export function getMemoryLimitLabel(group: ContainerGroup) {
  if (!group.mem_limit) {
    return 'No limit';
  }

  const percent = formatPercent(getPercent(group.mem_used, group.mem_limit));

  return `${percent} of ${formatBytes(group.mem_limit)}`;
}

export function getCoresLabel(cpu: number, cores: number) {
  const used = (cpu / 100) * cores;
  if (used < 0.01) {
    return '< 0.01 cores';
  }

  return `${used.toFixed(2)} cores`;
}
