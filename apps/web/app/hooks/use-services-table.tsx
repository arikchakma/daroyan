import { createColumnHelper } from '@tanstack/react-table';
import type { ColumnVisibilityState, SortingState } from '@tanstack/react-table';
import { useMemo } from 'react';
import { Link } from 'react-router';

import { ServiceStatusBadge } from '~/components/services/service-status-badge';
import { TrafficBars } from '~/components/services/traffic-bars';
import { SortableHeader } from '~/components/ui/sortable-header';
import { useDataTable } from '~/hooks/use-data-table';
import { resolveUpdater } from '~/lib/table';
import type { DataTableFeatures } from '~/lib/table';
import { cn } from '~/utils/classname';
import { formatRelative } from '~/utils/format';
import {
  formatErrorPercent,
  formatRate,
  getErrorPercent,
  getServiceLink,
  getServiceStatus,
  getTrafficBuckets,
  isErrorRateHigh,
} from '~/utils/services';
import type { Service } from '~/utils/services';
import { formatMicros, getServiceColor } from '~/utils/traces';

type ServiceRow = Service & { id: string };

const helper = createColumnHelper<DataTableFeatures, ServiceRow>();

export const SERVICE_COLUMN_LABELS: Record<string, string> = {
  status: 'Status',
  errors: 'Error Rate',
  p50: 'p50',
  p95: 'p95',
  p99: 'p99',
  lastSeen: 'Last Seen',
};

type UseServicesTableOptions = {
  services: Service[];
  rangeMs: number;
  range: string | null;
  columnVisibility: ColumnVisibilityState;
  sorting: SortingState;
  onSortingChange: (sorting: SortingState) => void;
};

export function useServicesTable(options: UseServicesTableOptions) {
  const { services, rangeMs, range, columnVisibility, sorting, onSortingChange } = options;

  const columns = useMemo(
    () =>
      helper.columns([
        helper.accessor('service', {
          id: 'service',
          header: ({ column }) => <SortableHeader column={column} label="Service" />,
          sortFn: 'text',
          sortDescFirst: false,
          cell: ({ row }) => (
            <span className="flex min-w-0 items-center gap-2.5">
              <span className="size-2 shrink-0 rounded-full" style={{ backgroundColor: getServiceColor(row.original.service) }} />
              <Link
                to={getServiceLink(row.original.service, range)}
                className="truncate font-medium outline-none after:absolute after:inset-0 focus-visible:underline"
              >
                {row.original.service}
              </Link>
            </span>
          ),
        }),
        helper.accessor((service) => getServiceStatus(service), {
          id: 'status',
          header: 'Status',
          enableSorting: false,
          meta: { width: 120, skeleton: 'badge' },
          cell: ({ getValue }) => <ServiceStatusBadge status={getValue()} />,
        }),
        helper.accessor('requests', {
          id: 'requests',
          header: ({ column }) => <SortableHeader column={column} label="Requests" />,
          sortFn: 'basic',
          meta: { width: 200, align: 'right' },
          cell: ({ row }) => (
            <span className="flex items-center justify-end gap-3">
              <TrafficBars buckets={getTrafficBuckets(row.original, rangeMs)} />
              <span className="w-16 text-text-secondary tabular-nums">{formatRate(row.original.requests, rangeMs)}</span>
            </span>
          ),
        }),
        helper.accessor((service) => getErrorPercent(service.errors, service.requests) ?? -1, {
          id: 'errors',
          header: ({ column }) => <SortableHeader column={column} label="Error Rate" />,
          sortFn: 'basic',
          meta: { width: 120, align: 'right' },
          cell: ({ row }) => (
            <span
              className={cn(
                'text-text-secondary tabular-nums',
                isErrorRateHigh(row.original.errors, row.original.requests) && 'text-tone-critical-fg'
              )}
            >
              {formatErrorPercent(row.original.errors, row.original.requests)}
            </span>
          ),
        }),
        ...(['p50', 'p95', 'p99'] as const).map((key) =>
          helper.accessor((service) => service[`${key}_us`] ?? -1, {
            id: key,
            header: ({ column }) => <SortableHeader column={column} label={SERVICE_COLUMN_LABELS[key]} />,
            sortFn: 'basic',
            meta: { width: 96, align: 'right', hideBelow: key === 'p95' ? 'sm' : 'lg' },
            cell: ({ row }) => (
              <span className="text-text-secondary tabular-nums">{formatMicros(row.original[`${key}_us`])}</span>
            ),
          })
        ),
        helper.accessor('last_seen_at', {
          id: 'lastSeen',
          header: ({ column }) => <SortableHeader column={column} label="Last Seen" />,
          sortFn: 'basic',
          meta: { width: 130, align: 'right', hideBelow: 'md' },
          cell: ({ getValue }) => <span className="text-text-secondary">{formatRelative(getValue())}</span>,
        }),
      ]),
    [rangeMs, range]
  );
  const data = useMemo(() => services.map((service) => ({ ...service, id: service.service })), [services]);

  return useDataTable({
    columns,
    data,
    state: { columnVisibility, sorting },
    onSortingChange: (updater) => onSortingChange(resolveUpdater(updater, sorting)),
  });
}
