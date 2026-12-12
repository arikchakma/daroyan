import { Tooltip } from '~/components/ui/tooltip';
import { cn } from '~/utils/classname';
import { formatRowTime } from '~/utils/format';
import { formatErrorPercent, formatRate, isErrorRateHigh } from '~/utils/services';
import type { TrafficBucket } from '~/utils/services';

type TrafficBarsProps = {
  buckets: TrafficBucket[];
};

export function TrafficBars(props: TrafficBarsProps) {
  const { buckets } = props;

  const getRate = (bucket: TrafficBucket) => bucket.requests / bucket.durationMs;
  const max = Math.max(Number.EPSILON, ...buckets.map(getRate));

  return (
    <Tooltip.Provider delay={0} closeDelay={0}>
      <div className="relative z-1 flex h-6 w-24 shrink-0 items-end gap-px">
        {buckets.map((bucket) => (
          <Tooltip.Root key={bucket.at}>
            <Tooltip.Trigger
              render={<span />}
              aria-label={`${formatRowTime(bucket.at)}: ${formatRate(bucket.requests, bucket.durationMs)}`}
              style={{ height: bucket.requests > 0 ? `${Math.max((getRate(bucket) / max) * 100, 12)}%` : undefined }}
              className={cn(
                'min-w-0.5 flex-1 rounded-[1px] hover:opacity-70',
                bucket.requests === 0 && 'h-0.5 bg-surface-fill-strong',
                bucket.requests > 0 && 'bg-chart-primary/70',
                isErrorRateHigh(bucket.errors, bucket.requests) && 'bg-tone-critical-fg'
              )}
            />
            <Tooltip.Portal>
              <Tooltip.Positioner side="top">
                <Tooltip.Popup className="flex-col items-start gap-0.5">
                  <span>{formatRowTime(bucket.at)}</span>
                  <span className="font-normal opacity-80">
                    {formatRate(bucket.requests, bucket.durationMs)} · {formatErrorPercent(bucket.errors, bucket.requests)} errors
                  </span>
                  <Tooltip.Arrow />
                </Tooltip.Popup>
              </Tooltip.Positioner>
            </Tooltip.Portal>
          </Tooltip.Root>
        ))}
      </div>
    </Tooltip.Provider>
  );
}
