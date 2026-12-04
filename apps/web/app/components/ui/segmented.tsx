import { useRef } from 'react';
import type { KeyboardEvent } from 'react';

type SegmentedProps<T extends string> = {
  label: string;
  value: T;
  items: { value: T; label: string }[];
  onValueChange: (value: T) => void;
  labelledBy?: string;
};

const KEY_STEPS: Record<string, number> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

function getNextIndex(key: string, index: number, count: number) {
  if (key === 'Home') {
    return 0;
  }
  if (key === 'End') {
    return count - 1;
  }

  const step = KEY_STEPS[key];
  if (step === undefined) {
    return undefined;
  }
  return (index + step + count) % count;
}

export function Segmented<T extends string>(props: SegmentedProps<T>) {
  const { label, value, items, onValueChange, labelledBy } = props;

  const buttons = useRef<(HTMLButtonElement | null)[]>([]);
  const selectedIndex = Math.max(items.findIndex((item) => item.value === value), 0);

  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const next = getNextIndex(event.key, index, items.length);
    if (next === undefined) {
      return;
    }

    event.preventDefault();
    onValueChange(items[next].value);
    buttons.current[next]?.focus();
  };

  return (
    <div
      role="radiogroup"
      aria-label={labelledBy ? undefined : label}
      aria-labelledby={labelledBy}
      className="flex flex-wrap items-center gap-1"
    >
      {items.map((item, index) => (
        <button
          key={item.value}
          ref={(button) => {
            buttons.current[index] = button;
          }}
          type="button"
          role="radio"
          aria-checked={value === item.value}
          tabIndex={index === selectedIndex ? 0 : -1}
          onClick={() => onValueChange(item.value)}
          onKeyDown={(event) => onKeyDown(event, index)}
          className="h-7 rounded-md px-2.5 text-body text-text-secondary outline-none hover:text-text-primary focus-visible:ring-2 focus-visible:ring-text-link/40 aria-checked:bg-surface-fill aria-checked:font-medium aria-checked:text-text-primary"
        >
          {item.label}
        </button>
      ))}
    </div>
  );
}
