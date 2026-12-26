import { useQuery } from '@tanstack/react-query';
import type { ColumnVisibilityState } from '@tanstack/react-table';
import { Link } from 'react-router';

import { Icon } from '~/components/icons/icon';
import { Button } from '~/components/ui/button';
import { ColumnMenu } from '~/components/ui/column-menu';
import { DataTable } from '~/components/ui/data-table';
import { EmptyState, NoResults } from '~/components/ui/empty-state';
import { PageBar } from '~/components/ui/page-bar';
import { RadioMenu } from '~/components/ui/radio-menu';
import { ViewsToolbar } from '~/components/ui/views-toolbar';
import { useListParams } from '~/hooks/use-list-params';
import { useSortParams } from '~/hooks/use-sort-params';
import { SERVICE_COLUMN_LABELS, useServicesTable } from '~/hooks/use-services-table';
import { useStoredState } from '~/hooks/use-stored-state';
import { serviceQueries } from '~/queries/services';
import { traceQueries } from '~/queries/traces';
import { readServiceRange, SERVICE_RANGES } from '~/utils/services';

const COLUMNS_KEY = 'daroyan.services.list-columns';

export function meta() {
  return [{ title: 'Services · Daroyan' }];
}

export default function ServicesPage() {
  const { searchParams, search, setParams, setSearch, reset } = useListParams();
  const rangeParam = searchParams.get('range');
  const range = readServiceRange(rangeParam);

  const [hiddenColumns, setHiddenColumns] = useStoredState<ColumnVisibilityState>(COLUMNS_KEY, {});
  const { sorting, onSortingChange } = useSortParams({
    sorts: { service: 'asc', requests: 'desc', errors: 'desc', p50: 'desc', p95: 'desc', p99: 'desc', lastSeen: 'desc' },
    defaultSort: 'requests',
  });

  const { data: status } = useQuery(traceQueries.status());
  const { data: services, isLoading } = useQuery(serviceQueries.list(range.ms));
  const text = search.trim().toLowerCase();
  const shown = (services ?? []).filter((service) => service.service.toLowerCase().includes(text));
  const table = useServicesTable({
    services: shown,
    rangeMs: range.ms,
    range: rangeParam,
    columnVisibility: hiddenColumns,
    sorting,
    onSortingChange,
  });

  if (status && !status.last_span_at) {
    return (
      <div className="flex min-h-full flex-col bg-surface-default">
        <PageBar icon="layout-grid" title="Services" />
        <EmptyState
          icon="layout-grid"
          marks={['check', 'clock', 'check']}
          title="No services yet"
          description="Point any OpenTelemetry SDK at Daroyan to see each service's requests, errors and latency, and which services call which."
        >
          <Button nativeButton={false} render={<Link to="/traces/setup" />} className="w-fit">
            <Icon name="settings" />
            Set Up Traces
          </Button>
        </EmptyState>
      </div>
    );
  }

  return (
    <div className="flex min-h-full flex-col bg-surface-default">
      <PageBar icon="layout-grid" title="Services">
        <RadioMenu
          icon="calendar"
          label={range.label}
          value={range.value}
          options={SERVICE_RANGES}
          onChange={(value) => setParams({ range: value === '1h' ? null : value })}
        />
      </PageBar>

      <div className="flex flex-1 flex-col gap-2 px-3 pb-3">
        <ViewsToolbar
          searchLabel="Search by service"
          search={search}
          onSearchChange={setSearch}
          isViewChanged={!!search}
          onReset={reset}
          actions={<ColumnMenu labels={SERVICE_COLUMN_LABELS} hidden={hiddenColumns} onChange={setHiddenColumns} />}
        />
        <DataTable table={table} label="Services" size="lg" isLoading={isLoading} />
        {services && shown.length === 0 && <NoResults title="No services found" onReset={reset} />}
      </div>
    </div>
  );
}
