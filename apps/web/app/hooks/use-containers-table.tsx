import type { Schemas } from '@daroyan/client';
import { createColumnHelper } from '@tanstack/react-table';
import { useMemo } from 'react';
import type { ReactNode } from 'react';

import { Sparkline } from '~/components/servers/sparkline';
import { Dash } from '~/components/ui/dash';
import { useDataTable } from '~/hooks/use-data-table';
import type { DataTableFeatures } from '~/lib/table';
import {
  getContainerColor,
  getContainerSubtitle,
  getCoresLabel,
  getGroupValues,
  getMemoryLimitLabel,
} from '~/utils/containers';
import { formatBytes, formatPercent, formatSpeed } from '~/utils/format';

type ContainerRow = Schemas['ContainerGroup'] & {
  id: string;
  color: string;
  cpuValues: number[];
  memoryValues: number[];
};

const helper = createColumnHelper<DataTableFeatures, ContainerRow>();

type StackedValueProps = {
  value: ReactNode;
  detail: ReactNode;
};

function StackedValue(props: StackedValueProps) {
  const { value, detail } = props;

  return (
    <span className="flex min-w-24 flex-col items-end gap-0.5 whitespace-nowrap">
      <span>{value}</span>
      <span className="text-caption font-normal text-text-tertiary">{detail}</span>
    </span>
  );
}

type SpeedValueProps = {
  value?: number | null;
};

function SpeedValue(props: SpeedValueProps) {
  const { value } = props;
  if (value === null || value === undefined) {
    return <Dash />;
  }

  return formatSpeed(value);
}

type UseContainersTableOptions = {
  groups: Schemas['ContainerGroup'][];
  points: Schemas['ContainerPoint'][];
  charted: string[];
  cores: number;
};

export function useContainersTable(options: UseContainersTableOptions) {
  const { groups, points, charted, cores } = options;

  const rows = useMemo(() => {
    const values = getGroupValues(points);

    return groups.map((group) => ({
      ...group,
      id: group.group,
      color: getContainerColor(charted.indexOf(group.group)),
      cpuValues: values.get(group.group)?.cpu ?? [],
      memoryValues: values.get(group.group)?.memory ?? [],
    }));
  }, [groups, points, charted]);

  const columns = useMemo(
    () =>
      helper.columns([
        helper.accessor('group', {
          header: 'Container',
          enableSorting: false,
          meta: { skeleton: 'lines' },
          cell: ({ row }) => (
            <span className="flex min-w-0 items-center gap-2.5">
              <span className="size-1.5 shrink-0 rounded-full" style={{ backgroundColor: row.original.color }} />
              <span className="flex min-w-0 flex-col gap-0.5">
                <span className="truncate font-medium">{row.original.group}</span>
                <span className="truncate text-caption font-normal text-text-tertiary">
                  {getContainerSubtitle(row.original)}
                </span>
              </span>
            </span>
          ),
        }),
        helper.accessor('cpu', {
          header: 'CPU',
          enableSorting: false,
          meta: { width: 168, align: 'right' },
          cell: ({ row }) => (
            <span className="flex items-center justify-end gap-3">
              <Sparkline values={row.original.cpuValues} />
              <StackedValue
                value={formatPercent(row.original.cpu, 2)}
                detail={getCoresLabel(row.original.cpu, cores)}
              />
            </span>
          ),
        }),
        helper.accessor('mem_used', {
          header: 'Memory',
          enableSorting: false,
          meta: { width: 196, align: 'right' },
          cell: ({ row }) => (
            <span className="flex items-center justify-end gap-3">
              <Sparkline values={row.original.memoryValues} />
              <StackedValue value={formatBytes(row.original.mem_used)} detail={getMemoryLimitLabel(row.original)} />
            </span>
          ),
        }),
        helper.display({
          id: 'network',
          header: 'Network',
          meta: { width: 120, align: 'right', hideBelow: 'md' },
          cell: ({ row }) => (
            <StackedValue
              value={
                <>
                  ↓ <SpeedValue value={row.original.net_in_speed} />
                </>
              }
              detail={
                <>
                  ↑ <SpeedValue value={row.original.net_out_speed} />
                </>
              }
            />
          ),
        }),
        helper.display({
          id: 'disk',
          header: 'Disk Read',
          meta: { width: 112, align: 'right', hideBelow: 'lg' },
          cell: ({ row }) => (
            <StackedValue
              value={<SpeedValue value={row.original.read_speed} />}
              detail={
                <>
                  Write <SpeedValue value={row.original.write_speed} />
                </>
              }
            />
          ),
        }),
      ]),
    [cores]
  );

  return useDataTable({ columns, data: rows });
}
