import type { ReactNode } from 'react';

import { cn } from '~/utils/classname';

type LogDetailRowProps = {
  label: string;
  mono?: boolean;
  children: ReactNode;
  actions?: ReactNode;
};

export function LogDetailRow(props: LogDetailRowProps) {
  const { label, mono, children, actions } = props;

  return (
    <div className="group relative flex items-start gap-3">
      <dt className="w-24 shrink-0 truncate text-text-secondary">{label}</dt>
      <dd className={cn('min-w-0 flex-1 wrap-anywhere', mono && 'font-mono text-code')}>{children}</dd>
      {actions && (
        <div className="pointer-events-none absolute -top-0.5 right-0 rounded-sm border border-border-ring bg-surface-default p-0.5 opacity-0 shadow-card group-focus-within:pointer-events-auto group-focus-within:opacity-100 group-hover:pointer-events-auto group-hover:opacity-100">
          {actions}
        </div>
      )}
    </div>
  );
}
