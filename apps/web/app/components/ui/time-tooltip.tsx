import { Tooltip as TooltipPrimitive } from '@base-ui/react/tooltip';
import type { ReactNode } from 'react';

import { cn } from '~/utils/classname';
import { formatDistanceLong, formatZoneLabel, getZoneParts } from '~/utils/format';

type ZoneRowProps = {
  label: string;
  date: string;
  time: string;
};

function ZoneRow(props: ZoneRowProps) {
  const { label, date, time } = props;

  return (
    <div className="flex items-center gap-2">
      <span className="min-w-12 rounded-[4px] bg-surface-fill px-1 text-center font-mono text-code-small text-text-secondary">
        {label}
      </span>
      <span className="flex-1 whitespace-nowrap">{date}</span>
      <span className="pl-4 font-mono whitespace-nowrap text-code text-text-secondary tabular-nums">{time}</span>
    </div>
  );
}

type TimeTooltipProps = {
  value: string | number;
  children: ReactNode;
  className?: string;
  precise?: boolean;
};

export function TimeTooltip(props: TimeTooltipProps) {
  const { value, children, className, precise = false } = props;

  const localZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  const localLabel = formatZoneLabel(value, localZone);
  const utc = getZoneParts(value, 'UTC', precise);
  const local = getZoneParts(value, localZone, precise);

  return (
    <TooltipPrimitive.Root>
      <TooltipPrimitive.Trigger
        render={<span />}
        className={cn('relative z-1 cursor-default', className)}
      >
        {children}
      </TooltipPrimitive.Trigger>
      <TooltipPrimitive.Portal>
        <TooltipPrimitive.Positioner className="z-99 outline-none" sideOffset={8}>
          <TooltipPrimitive.Popup className="flex w-max min-w-80 origin-(--transform-origin) flex-col gap-2.5 rounded-lg border border-border-ring bg-surface-default p-3 text-sm text-text-primary shadow-popover transition-[scale,opacity] duration-100 ease-out data-ending-style:scale-95 data-ending-style:opacity-0 data-instant:transition-none data-starting-style:scale-95 data-starting-style:opacity-0">
            <span className="text-small text-text-tertiary">{formatDistanceLong(value)}</span>

            <div className="flex flex-col gap-1.5">
              <ZoneRow label="UTC" date={utc.date} time={utc.time} />
              {localLabel !== 'UTC' && <ZoneRow label={localLabel} date={local.date} time={local.time} />}
            </div>
          </TooltipPrimitive.Popup>
        </TooltipPrimitive.Positioner>
      </TooltipPrimitive.Portal>
    </TooltipPrimitive.Root>
  );
}
