import { LogAttributeList } from '~/components/logs/log-attribute-list';
import { LogDetailRow } from '~/components/logs/log-detail-row';
import { LogValueActions } from '~/components/logs/log-value-actions';
import { TimeTooltip } from '~/components/ui/time-tooltip';
import { formatDuration, getRequestSummary, HTTP_KEYS } from '~/hooks/use-logs-table';
import type { LogRow } from '~/hooks/use-logs-table';
import { formatLogStamp } from '~/utils/format';
import type { QueryTerm } from '~/utils/log-search';

type LogDetailsProps = {
  line: LogRow;
  onFilter?: (term: QueryTerm) => void;
};

export function LogDetails(props: LogDetailsProps) {
  const { line, onFilter } = props;

  const values = (line.attributes ?? {}) as Record<string, unknown>;
  const request = getRequestSummary(line);
  const duration = formatDuration(values['duration_ms']);
  const attributes = Object.entries(values).filter(([key]) => !HTTP_KEYS.includes(key) && key !== 'stack.lines');
  const resource = Object.entries((line.resource ?? {}) as Record<string, unknown>);

  return (
    <aside aria-label="Line Details" className="flex w-90 shrink-0 flex-col gap-5 p-6 max-lg:w-full max-lg:px-4">
      <div className="flex flex-col gap-2">
        <h2 className="text-body font-medium">Details</h2>
        <dl className="flex flex-col gap-2 text-body">
          <LogDetailRow label="Time" mono>
            <TimeTooltip value={line.at} precise>{formatLogStamp(line.at)}</TimeTooltip>
          </LogDetailRow>
          {request && (
            <LogDetailRow label="Request" mono>
              {request}
            </LogDetailRow>
          )}
          {duration && <LogDetailRow label="Duration">{duration}</LogDetailRow>}
          <LogDetailRow label="Server">{line.serverName}</LogDetailRow>
          <LogDetailRow
            label="Source"
            actions={onFilter && <LogValueActions name="service" value={line.service} onFilter={onFilter} />}
          >
            {line.service}
          </LogDetailRow>
          <LogDetailRow label="Stream">{line.stream}</LogDetailRow>
          {line.trace_id && (
            <LogDetailRow label="Trace" mono>
              {line.trace_id}
            </LogDetailRow>
          )}
        </dl>
      </div>
      {attributes.length > 0 && <LogAttributeList title="Attributes" entries={attributes} onFilter={onFilter} />}
      {resource.length > 0 && <LogAttributeList title="Resource" entries={resource} onFilter={onFilter} />}
    </aside>
  );
}
