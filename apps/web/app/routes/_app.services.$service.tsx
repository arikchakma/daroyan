import { useQuery } from '@tanstack/react-query';
import { Link } from 'react-router';

import { Icon } from '~/components/icons/icon';
import { MetricSideCard } from '~/components/metrics/metric-side-card';
import { MetricSideRow } from '~/components/metrics/metric-side-row';
import { DetailCard, DetailEmpty, DetailSection } from '~/components/servers/detail-table';
import { Spec } from '~/components/servers/spec';
import { ServiceCharts } from '~/components/services/service-charts';
import { ServiceConnections } from '~/components/services/service-connections';
import { Button } from '~/components/ui/button';
import { DataTable } from '~/components/ui/data-table';
import { PageBar } from '~/components/ui/page-bar';
import { RadioMenu } from '~/components/ui/radio-menu';
import { Skeleton } from '~/components/ui/skeleton';
import { useListParams } from '~/hooks/use-list-params';
import { useOperationsTable } from '~/hooks/use-operations-table';
import { serviceQueries } from '~/queries/services';
import { issueQueries } from '~/queries/traces';
import { formatClock, formatCount, formatRelative, pluralize } from '~/utils/format';
import {
  formatErrorPercent,
  formatRate,
  getServiceAlertLink,
  getServiceIssuesLink,
  getServiceTracesLink,
  isErrorRateHigh,
  readServiceRange,
  SERVICE_RANGES,
} from '~/utils/services';
import { formatMicros } from '~/utils/traces';

import type { Route } from './+types/_app.services.$service';

const VISIBLE_ISSUES = 4;

export function meta(props: Route.MetaArgs) {
  return [{ title: `${props.params.service} · Services · Daroyan` }];
}

export default function ServicePage(props: Route.ComponentProps) {
  const { service: name } = props.params;

  const { searchParams, setParams } = useListParams();
  const rangeParam = searchParams.get('range');
  const range = readServiceRange(rangeParam);

  const { data: service, isLoading, isError } = useQuery(serviceQueries.detail(name, range.ms));
  const { data: issues = [] } = useQuery(issueQueries.list());
  const serviceIssues = issues
    .filter((issue) => issue.service === name)
    .sort((a, b) => b.last_seen_at - a.last_seen_at)
    .slice(0, VISIBLE_ISSUES);

  const endpoints = useOperationsTable({ operations: service?.endpoints ?? [], nameLabel: 'Endpoint', rangeMs: range.ms });
  const databases = useOperationsTable({ operations: service?.databases ?? [], nameLabel: 'Query', rangeMs: range.ms, isCode: true });
  const externals = useOperationsTable({ operations: service?.externals ?? [], nameLabel: 'Host', rangeMs: range.ms });

  const topBar = (
    <PageBar backTo={rangeParam ? `/services?range=${rangeParam}` : '/services'} icon="layout-grid" title="Services">
      <RadioMenu
        icon="calendar"
        label={range.label}
        value={range.value}
        options={SERVICE_RANGES}
        onChange={(value) => setParams({ range: value === '1h' ? null : value })}
      />
      <Button nativeButton={false} variant="secondary" render={<Link to={getServiceAlertLink(name)} />} className="w-fit">
        Create Alert
      </Button>
      <Button nativeButton={false} render={<Link to={getServiceTracesLink(name)} />} className="w-fit">
        <Icon name="layers" />
        View Traces
      </Button>
    </PageBar>
  );

  if (isLoading) {
    return (
      <div className="flex min-h-full flex-col bg-surface-page">
        {topBar}
        <div className="flex flex-1 justify-center px-10 pt-3 pb-12">
          <div className="flex w-full max-w-240 min-w-0 flex-col gap-3">
            <Skeleton className="h-8 w-80" />
            <Skeleton className="h-4 w-60" />
            <Skeleton size="block" className="mt-3 h-40 w-full rounded-2xl" />
            <Skeleton size="block" className="h-61 w-full rounded-2xl" />
          </div>
        </div>
      </div>
    );
  }

  if (!service) {
    return (
      <div className="flex h-full flex-col bg-surface-page">
        {topBar}
        <div className="flex flex-1 flex-col items-center justify-center gap-1 pb-20">
          <p className="text-title-section font-medium text-text-primary">{isError ? 'Service Not Found' : 'Service Not Loaded'}</p>
          <p className="text-body text-text-secondary">
            {isError ? `${name} sent no requests in the ${range.label.toLowerCase()}.` : 'Try again in a moment.'}
          </p>
        </div>
      </div>
    );
  }

  const outgoing = service.callees.filter((edge) => edge.callee_kind === 'service').length;
  const specs = [
    { label: 'Requests', value: formatRate(service.requests, range.ms), detail: `${formatCount(service.requests)} total` },
    {
      label: 'Error Rate',
      value: formatErrorPercent(service.errors, service.requests),
      detail: `${formatCount(service.errors)} failed`,
      valueCritical: isErrorRateHigh(service.errors, service.requests),
    },
    { label: 'p50', value: formatMicros(service.p50_us), detail: range.label.toLowerCase() },
    { label: 'p95', value: formatMicros(service.p95_us), detail: range.label.toLowerCase() },
    { label: 'p99', value: formatMicros(service.p99_us), detail: range.label.toLowerCase() },
    service.last_seen_at > 0
      ? { label: 'Last Request', value: formatClock(service.last_seen_at), detail: formatRelative(service.last_seen_at) }
      : { label: 'Calls', value: formatCount(outgoing), detail: pluralize(outgoing, 'service') },
  ];

  return (
    <div className="flex min-h-full flex-col bg-surface-page">
      {topBar}
      <div className="flex flex-1 justify-center px-10 pt-3 pb-12 max-lg:px-4">
        <div className="flex w-full max-w-240 min-w-0 flex-col gap-6">
          <div className="flex flex-col gap-1">
            <h1 className="truncate text-title-page font-semibold text-text-primary">{service.service}</h1>
            <p className="text-body text-text-secondary">
              {[
                pluralize(service.endpoints.length, 'endpoint'),
                pluralize(service.callers.length, 'caller'),
                pluralize(service.callees.length, 'dependency', 'dependencies'),
              ].join(' · ')}
            </p>
          </div>

          <div className="flex flex-col gap-4 lg:flex-row">
            <div className="min-w-0 flex-1 overflow-hidden rounded-2xl border border-border-ring bg-surface-default shadow-card">
              <div className="grid grid-cols-2 gap-px bg-border-row md:grid-cols-3">
                {specs.map((spec) => (
                  <Spec key={spec.label} {...spec} />
                ))}
              </div>
            </div>
            <MetricSideCard
              title="Latest Issues"
              linkLabel="View Issues"
              linkTo={getServiceIssuesLink(name)}
              empty={serviceIssues.length === 0 ? 'No exceptions in the last 14 days.' : undefined}
            >
              {serviceIssues.map((issue) => (
                <MetricSideRow
                  key={issue.fingerprint}
                  to={`/issues/${issue.fingerprint}`}
                  label={issue.kind}
                  detail={formatCount(issue.count)}
                />
              ))}
            </MetricSideCard>
          </div>

          <DetailSection title="Connections" summary={pluralize(service.callers.length + service.callees.length, 'connection')}>
            <ServiceConnections service={service} rangeMs={range.ms} rangeLabel={range.label} range={rangeParam} />
          </DetailSection>

          <DetailSection title="Over Time" summary={range.label.toLowerCase()}>
            <ServiceCharts service={service} rangeMs={range.ms} to={service.until} />
          </DetailSection>

          <DetailSection title="Endpoints" summary={pluralize(service.endpoints.length, 'endpoint')}>
            <DetailCard>
              {service.endpoints.length > 0 ? (
                <DataTable table={endpoints} label="Endpoints" variant="card" size="lg" />
              ) : (
                <DetailEmpty>No server or consumer spans in this range.</DetailEmpty>
              )}
            </DetailCard>
          </DetailSection>

          <DetailSection title="Database Queries" summary={pluralize(service.databases.length, 'query', 'queries')}>
            <DetailCard>
              {service.databases.length > 0 ? (
                <DataTable table={databases} label="Database queries" variant="card" size="lg" />
              ) : (
                <DetailEmpty>No spans with db.system in this range.</DetailEmpty>
              )}
            </DetailCard>
          </DetailSection>

          <DetailSection title="External Calls" summary={pluralize(service.externals.length, 'host')}>
            <DetailCard>
              {service.externals.length > 0 ? (
                <DataTable table={externals} label="External calls" variant="card" size="lg" />
              ) : (
                <DetailEmpty>No calls to hosts outside your services in this range.</DetailEmpty>
              )}
            </DetailCard>
          </DetailSection>
        </div>
      </div>
    </div>
  );
}
