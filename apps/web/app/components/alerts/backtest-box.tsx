import type { Schemas } from '@daroyan/client';
import type { ReactNode } from 'react';

import { TimeTooltip } from '~/components/ui/time-tooltip';
import { formatDate } from '~/utils/format';
import { getTimesText } from '~/utils/rule-form';

type BacktestBoxProps = {
  backtest?: Schemas['AlertRuleBacktest'];
  savedCount?: number;
};

export function BacktestBox(props: BacktestBoxProps) {
  const { backtest, savedCount } = props;

  if (!backtest) {
    return <BacktestNote>Finish the condition to see how often it would have fired.</BacktestNote>;
  }
  if (!backtest.is_supported) {
    return <BacktestNote>There is no history to check this rule against yet.</BacktestNote>;
  }

  const count = backtest.hits.length;
  const difference = savedCount === undefined ? 0 : count - savedCount;
  const compared = getComparedText(difference);

  return (
    <div className="flex flex-col gap-2 rounded-2xl bg-surface-subtle p-4 text-body">
      <span className="font-medium">
        {count === 0 ? 'Would not have fired' : `Would have fired ${getTimesText(count)}`}
        {compared}
      </span>
      {backtest.hits.slice(0, 3).map((hit) => (
        <div key={`${hit.server_id}-${hit.subject}-${hit.at}`} className="flex items-center gap-3">
          <span className="min-w-0 flex-1 truncate text-text-secondary">
            {hit.server_name} ·{' '}
            {hit.subject === 'CPU' || hit.subject === 'Memory' || hit.subject === 'Load' ? hit.value : hit.subject}
          </span>
          <TimeTooltip value={hit.at} className="shrink-0 text-text-tertiary">
            {formatDate(hit.at)}
          </TimeTooltip>
        </div>
      ))}
    </div>
  );
}

type BacktestNoteProps = {
  children: ReactNode;
};

function BacktestNote(props: BacktestNoteProps) {
  const { children } = props;

  return <div className="flex flex-col gap-2 rounded-2xl bg-surface-subtle p-4 text-body text-text-secondary">{children}</div>;
}

function getComparedText(difference: number) {
  if (difference === 0) {
    return '';
  }

  const direction = difference < 0 ? 'fewer' : 'more';
  return `, ${Math.abs(difference)} ${direction}`;
}
