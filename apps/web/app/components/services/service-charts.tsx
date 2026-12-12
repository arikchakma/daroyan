import { ChartLegend, getNiceMax, MetricChart } from '~/components/servers/metric-chart';
import { getSeriesColor } from '~/utils/metrics';
import { formatErrorPercent, formatRate, getErrorPercent, isErrorRateHigh } from '~/utils/services';
import type { ServiceDetail } from '~/utils/services';
import { formatMicros } from '~/utils/traces';

const MINUTE_MS = 60_000;

type ServiceChartsProps = {
  service: ServiceDetail;
  rangeMs: number;
  to: number;
};

function formatPerMinute(value: number) {
  return `${value >= 10 ? Math.round(value) : value.toFixed(1).replace(/\.0$/, '')}/min`;
}

export function ServiceCharts(props: ServiceChartsProps) {
  const { service, rangeMs, to } = props;

  const from = to - rangeMs;
  const bucketMs = service.slot_ms;
  const times = service.points.map((point) => point.at);
  const requests = service.points.map((point) => point.requests / (bucketMs / MINUTE_MS));
  const errors = service.points.map((point) => getErrorPercent(point.errors, point.requests) ?? 0);
  const latencies = (['p50_us', 'p95_us', 'p99_us'] as const).map((key, index) => ({
    label: key.slice(0, 3),
    values: service.points.map((point) => point[key] ?? null),
    color: getSeriesColor(index),
  }));
  const requestMax = getNiceMax(requests);
  const errorMax = getNiceMax(errors);
  const latencyMax = getNiceMax(latencies.flatMap((line) => line.values.filter((value) => value !== null)));

  return (
    <div className="grid grid-cols-1 gap-4 md:grid-cols-3">
      <MetricChart
        title="Requests"
        value={formatRate(service.requests, rangeMs)}
        detail={`${service.requests.toLocaleString('en-US')} total`}
        series={[{ label: 'Requests', values: requests }]}
        times={times}
        from={from}
        to={to}
        bucketMs={bucketMs}
        max={requestMax}
        maxLabel={formatPerMinute(requestMax)}
        formatValue={formatPerMinute}
      />
      <MetricChart
        title="Error Rate"
        value={formatErrorPercent(service.errors, service.requests)}
        detail={`${service.errors.toLocaleString('en-US')} failed`}
        isValueCritical={isErrorRateHigh(service.errors, service.requests)}
        series={[{ label: 'Error rate', values: errors, color: 'var(--color-tone-critical-fg)' }]}
        times={times}
        from={from}
        to={to}
        bucketMs={bucketMs}
        max={errorMax}
        maxLabel={`${errorMax}%`}
        formatValue={(value) => `${value.toFixed(1).replace(/\.0$/, '')}%`}
      />
      <MetricChart
        title="Latency"
        value={formatMicros(service.p95_us)}
        detail="p95"
        series={latencies}
        times={times}
        from={from}
        to={to}
        bucketMs={bucketMs}
        max={latencyMax}
        maxLabel={formatMicros(latencyMax)}
        formatValue={formatMicros}
        legend={<ChartLegend items={latencies.map((line) => ({ label: line.label, color: line.color }))} />}
      />
    </div>
  );
}
