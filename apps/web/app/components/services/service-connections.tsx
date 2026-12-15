import { useLayoutEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Link } from 'react-router';

import { Icon } from '~/components/icons/icon';
import type { IconName } from '~/components/icons/icon-paths';
import { cn } from '~/utils/classname';
import {
  formatErrorPercent,
  formatRate,
  getElbowPath,
  getServiceLink,
  isErrorRateHigh,
} from '~/utils/services';
import type { ServiceDetail } from '~/utils/services';
import { formatMicros, getServiceColor } from '~/utils/traces';

const VISIBLE_ITEMS = 6;

type ConnectionItem = {
  key: string;
  label: string;
  requests: number;
  errors: number;
  p95Us?: number | null;
  icon?: IconName;
  to?: string;
};

type ConnectionGroupProps = {
  title: string;
  side: 'in' | 'out';
  items: ConnectionItem[];
  rangeMs: number;
  empty: string;
};

function ConnectionGroup(props: ConnectionGroupProps) {
  const { title, side, items, rangeMs, empty } = props;

  const [isOpen, setIsOpen] = useState(items.length > 0);
  const hidden = items.length - VISIBLE_ITEMS;

  return (
    <div data-side={side} className="overflow-hidden rounded-2xl border border-border-ring bg-surface-default shadow-card">
      <button
        type="button"
        data-anchor
        onClick={() => setIsOpen(!isOpen)}
        className="flex h-11 w-full items-center gap-2 px-3.5 text-left outline-none focus-visible:bg-surface-row-hover"
      >
        <span className="text-body font-medium text-text-primary">{title}</span>
        <span
          className={cn(
            'flex h-5 min-w-5 items-center justify-center rounded-xs px-1.5 text-caption tabular-nums',
            items.length > 0 ? 'bg-button-primary text-text-on-primary' : 'bg-surface-fill text-text-secondary'
          )}
        >
          {items.length}
        </span>
        <Icon name={isOpen ? 'chevron-up' : 'chevron-down'} className="ml-auto size-4 text-icon-secondary" />
      </button>
      {isOpen && (
        <div className="flex flex-col border-t border-border-row px-2.5 py-1.5">
          {items.length === 0 && <p className="py-1.5 text-body text-text-tertiary">{empty}</p>}
          {items.slice(0, VISIBLE_ITEMS).map((item) => {
            const content = (
              <>
                {item.icon ? (
                  <Icon name={item.icon} className="size-3.5 shrink-0 text-icon-secondary" />
                ) : (
                  <span className="size-1.5 shrink-0 rounded-full" style={{ backgroundColor: getServiceColor(item.label) }} />
                )}
                <span className="min-w-0 flex-1 truncate">{item.label}</span>
                {isErrorRateHigh(item.errors, item.requests) && (
                  <span className="text-tone-critical-fg">{formatErrorPercent(item.errors, item.requests)}</span>
                )}
                <span className="text-text-tertiary">{formatRate(item.requests, rangeMs)}</span>
              </>
            );
            const className = 'flex h-8 items-center gap-2 rounded-md px-1 text-body text-text-secondary tabular-nums';
            const title = `${formatErrorPercent(item.errors, item.requests)} errors · p95 ${formatMicros(item.p95Us)}`;

            if (!item.to) {
              return (
                <div key={item.key} className={className} title={title}>
                  {content}
                </div>
              );
            }
            return (
              <Link key={item.key} to={item.to} className={cn(className, 'hover:bg-surface-fill hover:text-text-primary')} title={title}>
                {content}
              </Link>
            );
          })}
          {hidden > 0 && <p className="px-1 py-1.5 text-caption text-text-tertiary">{hidden} more</p>}
        </div>
      )}
    </div>
  );
}

type StatRowProps = {
  label: string;
  children: ReactNode;
  isCritical?: boolean;
};

function StatRow(props: StatRowProps) {
  const { label, children, isCritical } = props;

  return (
    <div className="flex items-center gap-3">
      <span className="text-body text-text-primary">{label}</span>
      <span className="h-px flex-1 bg-border-default" />
      <span
        className={cn(
          'rounded-full border border-border-default px-2.5 py-0.5 text-caption text-text-secondary tabular-nums',
          isCritical && 'border-tone-critical-bg bg-tone-critical-surface text-tone-critical-fg'
        )}
      >
        {children}
      </span>
    </div>
  );
}

type Wire = { key: string; d: string };

type ServiceConnectionsProps = {
  service: ServiceDetail;
  rangeMs: number;
  rangeLabel: string;
  range: string | null;
};

export function ServiceConnections(props: ServiceConnectionsProps) {
  const { service, rangeMs, rangeLabel, range } = props;

  const rootRef = useRef<HTMLDivElement>(null);
  const [wires, setWires] = useState<Wire[]>([]);

  const toItem = (name: string, edge: { requests: number; errors: number; p95_us?: number | null }, icon?: IconName, to?: string) => ({
    key: name,
    label: name,
    requests: edge.requests,
    errors: edge.errors,
    p95Us: edge.p95_us,
    icon,
    to,
  });
  const byRequests = (a: ConnectionItem, b: ConnectionItem) => b.requests - a.requests;
  const callees = (kind: string) => service.callees.filter((edge) => edge.callee_kind === kind);

  const endpoints = service.endpoints.map((operation) => toItem(operation.name, operation, 'link')).sort(byRequests);
  const callers = service.callers
    .map((edge) => toItem(edge.caller, edge, undefined, getServiceLink(edge.caller, range)))
    .sort(byRequests);
  const services = callees('service')
    .map((edge) => toItem(edge.callee, edge, undefined, getServiceLink(edge.callee, range)))
    .sort(byRequests);
  const databases = callees('database').map((edge) => toItem(edge.callee, edge, 'database')).sort(byRequests);
  const externals = callees('external').map((edge) => toItem(edge.callee, edge, 'globe')).sort(byRequests);

  useLayoutEffect(() => {
    const root = rootRef.current;
    if (!root) {
      return;
    }

    const draw = () => {
      const box = root.getBoundingClientRect();
      const center = root.querySelector<HTMLElement>('[data-side="center"]');
      if (!center || getComputedStyle(root).gridTemplateColumns.split(' ').length < 5) {
        setWires([]);
        return;
      }

      const hub = center.getBoundingClientRect();
      const hubY = center.querySelector('[data-anchor]')!.getBoundingClientRect();
      const y0 = hubY.top + hubY.height / 2 - box.top;
      const next = [...root.querySelectorAll<HTMLElement>('[data-side="in"], [data-side="out"]')].map((group, index) => {
        const frame = group.getBoundingClientRect();
        const anchor = group.querySelector('[data-anchor]')!.getBoundingClientRect();
        const y = anchor.top + anchor.height / 2 - box.top;
        const d =
          group.dataset.side === 'in'
            ? getElbowPath(frame.right - box.left, y, hub.left - box.left - 2, y0)
            : getElbowPath(hub.right - box.left, y0, frame.left - box.left - 2, y);
        return { key: `${group.dataset.side}-${index}`, d };
      });
      setWires(next);
    };

    const observer = new ResizeObserver(draw);
    observer.observe(root);
    root.querySelectorAll('[data-side]').forEach((element) => observer.observe(element));
    return () => observer.disconnect();
  }, []);

  const isHigh = isErrorRateHigh(service.errors, service.requests);

  return (
    <div className="rounded-2xl border border-border-ring bg-surface-canvas p-3 lg:p-6">
      <div
        ref={rootRef}
        className="relative grid items-start gap-3 lg:grid-cols-[minmax(0,1fr)_3.5rem_minmax(0,1.15fr)_3.5rem_minmax(0,1fr)] lg:gap-0"
      >
        <svg className="pointer-events-none absolute inset-0 size-full overflow-visible" aria-hidden="true">
          <defs>
            <marker
              id="connection-arrow"
              viewBox="0 0 10 10"
              refX="9"
              refY="5"
              markerWidth="10"
              markerHeight="10"
              markerUnits="userSpaceOnUse"
              orient="auto"
            >
              <path
                d="M 4 1 L 8.5 5 L 4 9"
                fill="none"
                strokeWidth="1.5"
                strokeLinecap="round"
                strokeLinejoin="round"
                className="stroke-text-tertiary"
              />
            </marker>
          </defs>
          {wires.map((wire) => (
            <path
              key={wire.key}
              d={wire.d}
              fill="none"
              strokeWidth="1.5"
              markerEnd="url(#connection-arrow)"
              className="stroke-text-tertiary"
            />
          ))}
        </svg>

        <div className="flex flex-col gap-4">
          <ConnectionGroup title="Endpoints" side="in" items={endpoints} rangeMs={rangeMs} empty="No server spans in this range." />
          <ConnectionGroup title="Callers" side="in" items={callers} rangeMs={rangeMs} empty="No services call this one." />
        </div>

        <div
          data-side="center"
          className="relative overflow-hidden rounded-2xl border border-border-ring bg-surface-default shadow-card lg:col-start-3"
        >
          <div data-anchor className="flex h-11 items-center gap-2 border-b border-border-row px-3.5">
            <span className="size-2 shrink-0 rounded-full" style={{ backgroundColor: getServiceColor(service.service) }} />
            <span className="min-w-0 flex-1 truncate text-body font-medium text-text-primary">{service.service}</span>
            <span className="relative flex size-2.5">
              <span
                className={cn(
                  'absolute inset-0 rounded-full opacity-30',
                  isHigh ? 'bg-tone-critical-fg' : 'bg-tone-success-solid'
                )}
              />
              <span className={cn('m-0.5 size-1.5 rounded-full', isHigh ? 'bg-tone-critical-fg' : 'bg-tone-success-solid')} />
            </span>
          </div>
          <div className="flex flex-col gap-2.5 px-3.5 pt-3 pb-3.5">
            <span className="text-body text-text-tertiary">{rangeLabel}</span>
            <StatRow label="Requests">{formatRate(service.requests, rangeMs)}</StatRow>
            <StatRow label="Error Rate" isCritical={isHigh}>
              {formatErrorPercent(service.errors, service.requests)}
            </StatRow>
            <StatRow label="p95 Latency">{formatMicros(service.p95_us)}</StatRow>
          </div>
        </div>

        <div className="flex flex-col gap-4 lg:col-start-5">
          <ConnectionGroup title="Services" side="out" items={services} rangeMs={rangeMs} empty="Calls no other services." />
          <ConnectionGroup title="Databases" side="out" items={databases} rangeMs={rangeMs} empty="No database spans in this range." />
          <ConnectionGroup title="External" side="out" items={externals} rangeMs={rangeMs} empty="No calls to outside hosts." />
        </div>
      </div>
    </div>
  );
}
