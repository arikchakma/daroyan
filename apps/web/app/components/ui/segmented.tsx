type SegmentedProps<T extends string> = {
  label: string;
  value: T;
  items: { value: T; label: string }[];
  onValueChange: (value: T) => void;
  labelledBy?: string;
};

export function Segmented<T extends string>(props: SegmentedProps<T>) {
  const { label, value, items, onValueChange, labelledBy } = props;

  return (
    <div
      role="radiogroup"
      aria-label={labelledBy ? undefined : label}
      aria-labelledby={labelledBy}
      className="flex flex-wrap items-center gap-1"
    >
      {items.map((item) => (
        <button
          key={item.value}
          type="button"
          role="radio"
          aria-checked={value === item.value}
          onClick={() => onValueChange(item.value)}
          className="h-7 rounded-md px-2.5 text-body text-text-secondary outline-none hover:text-text-primary focus-visible:ring-2 focus-visible:ring-text-link/40 aria-checked:bg-surface-fill aria-checked:font-medium aria-checked:text-text-primary"
        >
          {item.label}
        </button>
      ))}
    </div>
  );
}
