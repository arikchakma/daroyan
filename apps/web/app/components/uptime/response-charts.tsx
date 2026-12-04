import type { Schemas } from '@daroyan/client';

import { ChartLegend, getNiceMax, MetricChart } from '~/components/servers/metric-chart';
import { DAY_MS, getAverage } from '~/utils/format';
import { cn } from '~/utils/classname';
import { formatMs, formatPacketLoss, formatUptime } from '~/utils/uptime';

const BUCKET_MS = 10 * 60 * 1000;

type ResponseChartsProps = {
  kind: string;
  points: Schemas['UptimePoint'][];
  to: number;
};

export function ResponseCharts(props: ResponseChartsProps) {
  const { kind, points, to } = props;

  const from = to - DAY_MS;
  const times = points.map((point) => point.at);
  const response = points.map((point) => point.response_ms ?? 0);
  const availability = points.map((point) => (point.total > 0 ? ((point.total - point.down) / point.total) * 100 : 100));
  const total = points.reduce((sum, point) => sum + point.total, 0);
  const down = points.reduce((sum, point) => sum + point.down, 0);
  const average = getAverage(points.map((point) => point.response_ms));
  const max = getNiceMax(response);
  const dns = points.map((point) => point.dns_ms ?? 0);
  const tls = points.map((point) => point.tls_ms ?? 0);
  const dnsAverage = getAverage(points.map((point) => point.dns_ms));
  const tlsAverage = getAverage(points.map((point) => point.tls_ms));
  const handshakeMax = getNiceMax([...dns, ...tls]);
  const loss = points.map((point) => point.packet_loss ?? 0);
  const lossAverage = getAverage(points.map((point) => point.packet_loss));
  const isPing = kind === 'ping';
  const hasHandshake = kind === 'http' || kind === 'tcp';

  return (
    <div className={cn('grid grid-cols-1 gap-4', isPing || hasHandshake ? 'sm:grid-cols-3' : 'sm:grid-cols-2')}>
      <MetricChart
        title={isPing ? 'Round Trip' : 'Response'}
        value={formatMs(average)}
        detail="average"
        series={[{ label: 'Response', values: response }]}
        times={times}
        from={from}
        to={to}
        bucketMs={BUCKET_MS}
        max={max}
        maxLabel={formatMs(max)}
        formatValue={formatMs}
      />
      {isPing && (
        <MetricChart
          title="Packet Loss"
          value={formatPacketLoss(lossAverage)}
          detail="average"
          isValueCritical={(lossAverage ?? 0) > 0}
          series={[{ label: 'Packet loss', values: loss }]}
          times={times}
          from={from}
          to={to}
          bucketMs={BUCKET_MS}
          max={100}
          maxLabel="100%"
          formatValue={formatPacketLoss}
        />
      )}
      {hasHandshake && (
        <MetricChart
          title="DNS and TLS"
          value={formatMs(dnsAverage === null && tlsAverage === null ? null : (dnsAverage ?? 0) + (tlsAverage ?? 0))}
          detail="average"
          series={[
            { label: 'DNS', values: dns },
            { label: 'TLS', values: tls, isSecondary: true },
          ]}
          times={times}
          from={from}
          to={to}
          bucketMs={BUCKET_MS}
          max={handshakeMax}
          maxLabel={formatMs(handshakeMax)}
          formatValue={formatMs}
          legend={
            <ChartLegend
              items={[
                { label: `DNS ${formatMs(dnsAverage)}` },
                { label: `TLS ${formatMs(tlsAverage)}`, isSecondary: true },
              ]}
            />
          }
        />
      )}
      <MetricChart
        title="Availability"
        value={formatUptime(total > 0 ? (total - down) / total : null)}
        detail="last 24 hours"
        isValueCritical={down > 0}
        series={[{ label: 'Availability', values: availability }]}
        times={times}
        from={from}
        to={to}
        bucketMs={BUCKET_MS}
        max={100}
        maxLabel="100%"
        formatValue={(value) => `${value.toFixed(1)}%`}
      />
    </div>
  );
}
