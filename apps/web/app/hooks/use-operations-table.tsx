import { createColumnHelper } from '@tanstack/react-table';
import { useMemo } from 'react';

import { Badge } from '~/components/ui/badge';
import { useDataTable } from '~/hooks/use-data-table';
import type { DataTableFeatures } from '~/lib/table';
import { cn } from '~/utils/classname';
import { formatErrorPercent, formatRate, isErrorRateHigh } from '~/utils/services';
import type { ServiceOperation } from '~/utils/services';
import { formatMicros } from '~/utils/traces';

type OperationRow = ServiceOperation & { id: string };

const helper = createColumnHelper<DataTableFeatures, OperationRow>();

type UseOperationsTableOptions = {
  operations: ServiceOperation[];
  nameLabel: string;
  rangeMs: number;
  isCode?: boolean;
};

export function useOperationsTable(options: UseOperationsTableOptions) {
  const { operations, nameLabel, rangeMs, isCode = false } = options;

  const columns = useMemo(
    () =>
      helper.columns([
        helper.accessor('name', {
          header: nameLabel,
          enableSorting: false,
          cell: ({ row }) => (
            <span className="flex min-w-0 items-center gap-2">
              {row.original.system && <Badge>{row.original.system}</Badge>}
              <span className={cn('truncate', isCode ? 'font-mono text-code' : 'font-medium')} title={row.original.name}>
                {row.original.name}
              </span>
            </span>
          ),
        }),
        helper.accessor('requests', {
          header: 'Requests',
          enableSorting: false,
          meta: { width: 96, align: 'right' },
          cell: ({ getValue }) => <span className="tabular-nums">{formatRate(getValue(), rangeMs)}</span>,
        }),
        helper.accessor('errors', {
          header: 'Errors',
          enableSorting: false,
          meta: { width: 80, align: 'right', hideBelow: 'sm' },
          cell: ({ row }) => (
            <span
              className={cn(
                'tabular-nums',
                isErrorRateHigh(row.original.errors, row.original.requests) && 'text-tone-critical-fg'
              )}
            >
              {formatErrorPercent(row.original.errors, row.original.requests)}
            </span>
          ),
        }),
        ...(['p50_us', 'p95_us', 'p99_us'] as const).map((key) =>
          helper.accessor(key, {
            header: key.slice(0, 3),
            enableSorting: false,
            meta: { width: 80, align: 'right', hideBelow: key === 'p95_us' ? undefined : 'md' },
            cell: ({ getValue }) => <span className="tabular-nums">{formatMicros(getValue())}</span>,
          })
        ),
        helper.accessor('total_us', {
          header: 'Total Time',
          enableSorting: false,
          meta: { width: 96, align: 'right', hideBelow: 'lg' },
          cell: ({ getValue }) => <span className="tabular-nums">{formatMicros(getValue())}</span>,
        }),
      ]),
    [nameLabel, rangeMs, isCode]
  );
  const data = useMemo(
    () => operations.map((operation) => ({ ...operation, id: `${operation.system ?? ''}:${operation.name}` })),
    [operations]
  );

  return useDataTable({ columns, data });
}
