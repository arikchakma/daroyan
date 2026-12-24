import type { Schemas } from '@daroyan/client';
import { createColumnHelper } from '@tanstack/react-table';
import { useMemo } from 'react';

import { DataTable } from '~/components/ui/data-table';
import { TimeTooltip } from '~/components/ui/time-tooltip';
import { UptimeStatusBadge } from '~/components/uptime/uptime-status-badge';
import { useDataTable } from '~/hooks/use-data-table';
import type { DataTableFeatures } from '~/lib/table';
import { formatEventTime } from '~/utils/format';
import { formatMs, formatPacketLoss, getPingReplies } from '~/utils/uptime';

function getTimings(result: Schemas['UptimeResult']) {
  return [
    ['DNS', result.dns_ms],
    ['Connect', result.connect_ms],
    ['TLS', result.tls_ms],
    ['First byte', result.ttfb_ms],
  ]
    .flatMap(([label, ms]) => (ms === null || ms === undefined ? [] : [`${label} ${formatMs(ms as number)}`]))
    .join(' · ');
}

type ResultRow = Schemas['UptimeResult'] & { id: string };

const resultHelper = createColumnHelper<DataTableFeatures, ResultRow>();

type RecentChecksTableProps = {
  kind: string;
  results: Schemas['UptimeResult'][];
};

export function RecentChecksTable(props: RecentChecksTableProps) {
  const { kind, results } = props;

  const isPing = kind === 'ping';

  const columns = useMemo(
    () =>
      resultHelper.columns([
        resultHelper.accessor('at', {
          header: 'Time',
          enableSorting: false,
          meta: { width: 120 },
          cell: ({ getValue }) => (
            <TimeTooltip value={getValue()} className="font-mono text-code-small">
              {formatEventTime(getValue())}
            </TimeTooltip>
          ),
        }),
        resultHelper.accessor('status', {
          header: 'Status',
          enableSorting: false,
          meta: { width: 120 },
          cell: ({ getValue }) => <UptimeStatusBadge status={getValue()} />,
        }),
        resultHelper.display({
          id: 'detail',
          header: 'Detail',
          cell: ({ row }) =>
            row.original.error ? (
              <span className="block truncate text-text-secondary">{row.original.error}</span>
            ) : (
              <span className="block truncate text-text-tertiary">
                {isPing ? getPingReplies(row.original.packet_loss) : getTimings(row.original)}
              </span>
            ),
        }),
        isPing
          ? resultHelper.accessor('packet_loss', {
              header: 'Loss',
              enableSorting: false,
              meta: { width: 80 },
              cell: ({ getValue }) => formatPacketLoss(getValue()),
            })
          : resultHelper.accessor('code', {
              header: 'Code',
              enableSorting: false,
              meta: { width: 80 },
              cell: ({ getValue }) => <span className="font-mono text-code-small">{getValue() ?? '—'}</span>,
            }),
        resultHelper.accessor('response_ms', {
          header: isPing ? 'Round Trip' : 'Response',
          enableSorting: false,
          meta: { width: 100, align: 'right' },
          cell: ({ getValue }) => formatMs(getValue()),
        }),
      ]),
    [isPing]
  );
  const rows = useMemo(() => results.map((result, index) => ({ ...result, id: `${result.at}-${index}` })), [results]);
  const table = useDataTable({ columns, data: rows });

  return <DataTable table={table} label="Recent Checks" variant="card" size="sm" />;
}
