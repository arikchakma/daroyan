import { createColumnHelper } from '@tanstack/react-table';
import type { ColumnVisibilityState } from '@tanstack/react-table';
import { useMemo } from 'react';
import { Link } from 'react-router';

import { useDataTable } from '~/hooks/use-data-table';
import type { DataTableFeatures } from '~/lib/table';
import { cn } from '~/utils/classname';
import { formatRowTime } from '~/utils/format';
import { formatErrorPercent, formatRate, getServiceLink, isErrorRateHigh } from '~/utils/services';
import type { Service } from '~/utils/services';
import { formatMicros, getServiceColor } from '~/utils/traces';

type ServiceRow = Service & { id: string };

const helper = createColumnHelper<DataTableFeatures, ServiceRow>();

export const SERVICE_COLUMN_LABELS: Record<string, string> = {
  errors: 'Error Rate',
  p50_us: 'p50',
  p95_us: 'p95',
  p99_us: 'p99',
  last_seen_at: 'Last Seen',
};

type UseServicesTableOptions = {
  services: Service[];
  rangeMs: number;
  range: string | null;
  columnVisibility: ColumnVisibilityState;
};

export function useServicesTable(options: UseServicesTableOptions) {
  const { services, rangeMs, range, columnVisibility } = options;

  const columns = useMemo(
    () =>
      helper.columns([
        helper.accessor('service', {
          header: 'Service',
          enableSorting: false,
          cell: ({ row }) => (
            <span className="flex min-w-0 items-center gap-2.5">
              <span className="size-1.5 shrink-0 rounded-full" style={{ backgroundColor: getServiceColor(row.original.service) }} />
              <Link
                to={getServiceLink(row.original.service, range)}
                className="truncate text-caption font-medium outline-none after:absolute after:inset-0 focus-visible:underline"
              >
                {row.original.service}
              </Link>
            </span>
          ),
        }),
        helper.accessor('requests', {
          header: 'Requests',
          enableSorting: false,
          meta: { width: 104, align: 'right' },
          cell: ({ row }) => (
            <span className="text-caption text-text-secondary tabular-nums">{formatRate(row.original.requests, rangeMs)}</span>
          ),
        }),
        helper.accessor('errors', {
          header: 'Error Rate',
          enableSorting: false,
          meta: { width: 96, align: 'right' },
          cell: ({ row }) => (
            <span
              className={cn(
                'text-caption text-text-secondary tabular-nums',
                isErrorRateHigh(row.original.errors, row.original.requests) && 'text-tone-critical-fg'
              )}
            >
              {formatErrorPercent(row.original.errors, row.original.requests)}
            </span>
          ),
        }),
        ...(['p50_us', 'p95_us', 'p99_us'] as const).map((key) =>
          helper.accessor(key, {
            header: SERVICE_COLUMN_LABELS[key],
            enableSorting: false,
            meta: { width: 84, align: 'right', hideBelow: key === 'p95_us' ? undefined : 'md' },
            cell: ({ getValue }) => (
              <span className="text-caption text-text-secondary tabular-nums">{formatMicros(getValue())}</span>
            ),
          })
        ),
        helper.accessor('last_seen_at', {
          header: 'Last Seen',
          enableSorting: false,
          meta: { width: 126, align: 'right', hideBelow: 'sm' },
          cell: ({ getValue }) => (
            <span className="text-caption text-text-secondary tabular-nums">{formatRowTime(getValue())}</span>
          ),
        }),
      ]),
    [rangeMs, range]
  );
  const data = useMemo(() => services.map((service) => ({ ...service, id: service.service })), [services]);

  return useDataTable({ columns, data, state: { columnVisibility } });
}
