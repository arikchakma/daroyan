import type { IconName } from '~/components/icons/icon-paths';
import { Icon } from '~/components/icons/icon';
import { Tooltip } from '~/components/ui/tooltip';
import { toast } from '~/lib/toast';
import type { QueryTerm } from '~/utils/log-search';

type LogValueActionProps = {
  label: string;
  icon: IconName;
  onClick: () => void;
};

function LogValueAction(props: LogValueActionProps) {
  const { label, icon, onClick } = props;

  return (
    <Tooltip.Root>
      <Tooltip.Trigger
        delay={200}
        aria-label={label}
        onClick={onClick}
        className="flex size-6 items-center justify-center rounded-full text-text-secondary outline-none hover:bg-surface-fill hover:text-text-primary focus-visible:ring-2 focus-visible:ring-text-link/40"
      >
        <Icon name={icon} className="size-3.5" />
      </Tooltip.Trigger>
      <Tooltip.Portal>
        <Tooltip.Positioner side="top">
          <Tooltip.Popup>
            <Tooltip.Arrow />
            {label}
          </Tooltip.Popup>
        </Tooltip.Positioner>
      </Tooltip.Portal>
    </Tooltip.Root>
  );
}

type LogValueActionsProps = {
  name: string;
  value: string;
  onFilter: (term: QueryTerm) => void;
};

export function LogValueActions(props: LogValueActionsProps) {
  const { name, value, onFilter } = props;

  const copyValue = () => {
    void navigator.clipboard.writeText(value).then(() => toast.success('Copied the value'));
  };

  return (
    <div className="flex gap-0.5">
      <LogValueAction
        label="Show only"
        icon="plus"
        onClick={() => onFilter({ key: name, kind: 'text', values: [value], negate: false })}
      />
      <LogValueAction
        label="Exclude"
        icon="minus"
        onClick={() => onFilter({ key: name, kind: 'text', values: [value], negate: true })}
      />
      <LogValueAction label="Copy value" icon="copy" onClick={copyValue} />
    </div>
  );
}
