import type { Schemas } from '@daroyan/client';
import { useQuery } from '@tanstack/react-query';
import { useMemo } from 'react';

import { DetailCard, DetailSection } from '~/components/servers/detail-table';
import { ChartLegend, getNiceMax, MetricChart } from '~/components/servers/metric-chart';
import { DataTable } from '~/components/ui/data-table';
import { useContainersTable } from '~/hooks/use-containers-table';
import { serverQueries } from '~/queries/servers';
import type { MetricRange } from '~/queries/servers';
import {
  CHARTED_CONTAINERS,
  getChartedGroups,
  getContainerCount,
  getContainerSeries,
  getStackedTotals,
  hasOtherContainers,
} from '~/utils/containers';
import { formatBytes, formatPercent, getPercent } from '~/utils/format';
import { readMetricRange } from '~/utils/metrics';

type ContainersSectionProps = {
  serverId: string;
  host: Schemas['Host'];
  range: MetricRange;
  hasContainers: boolean;
};

export function ContainersSection(props: ContainersSectionProps) {
  const { serverId, host, range, hasContainers } = props;

  const { data, dataUpdatedAt } = useQuery({
    ...serverQueries.containers(serverId, range),
    enabled: hasContainers,
  });
  const to = dataUpdatedAt || Date.now();
  const from = to - readMetricRange(range).ms;

  const groups = useMemo(() => data?.groups ?? [], [data]);
  const points = useMemo(() => data?.points ?? [], [data]);
  const charted = useMemo(() => getChartedGroups(groups), [groups]);
  const hasOther = useMemo(() => hasOtherContainers(points, charted), [points, charted]);
  const cpu = useMemo(
    () => getContainerSeries(points, charted, hasOther, (point) => point.cpu),
    [points, charted, hasOther]
  );
  const memory = useMemo(
    () => getContainerSeries(points, charted, hasOther, (point) => point.mem_used),
    [points, charted, hasOther]
  );
  const table = useContainersTable({ groups, points, charted, cores: host.cpu_cores });

  if (!hasContainers || groups.length === 0) {
    return null;
  }

  const cpuNow = groups.reduce((total, group) => total + group.cpu, 0);
  const memoryNow = groups.reduce((total, group) => total + group.mem_used, 0);
  const cpuMax = getNiceMax(getStackedTotals(cpu.series));
  const memoryMax = getNiceMax(getStackedTotals(memory.series));
  const legend = <ChartLegend items={cpu.series.map((line) => ({ label: line.label, color: line.color }))} isWrapped />;
  const summary =
    groups.length > CHARTED_CONTAINERS
      ? `${getContainerCount(groups)} · top ${CHARTED_CONTAINERS} by memory`
      : getContainerCount(groups);

  return (
    <DetailSection title="Containers" summary={summary}>
      <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
        <MetricChart
          title="CPU"
          value={formatPercent(cpuNow, 1)}
          detail={`of ${host.cpu_cores} vCPU`}
          series={cpu.series}
          times={cpu.times}
          from={from}
          to={to}
          bucketMs={data?.bucket_ms ?? 10_000}
          max={cpuMax}
          maxLabel={formatPercent(cpuMax, cpuMax < 1 ? 1 : 0)}
          formatValue={(value) => formatPercent(value, 2)}
          legend={legend}
          isStacked
        />
        <MetricChart
          title="Memory"
          value={formatBytes(memoryNow)}
          detail={`${formatPercent(getPercent(memoryNow, host.mem_total))} of ${formatBytes(host.mem_total)}`}
          series={memory.series}
          times={memory.times}
          from={from}
          to={to}
          bucketMs={data?.bucket_ms ?? 10_000}
          max={memoryMax}
          maxLabel={formatBytes(memoryMax)}
          formatValue={formatBytes}
          legend={legend}
          isStacked
        />
      </div>
      <DetailCard>
        <DataTable table={table} label="Containers" variant="card" size="lg" />
      </DetailCard>
    </DetailSection>
  );
}
