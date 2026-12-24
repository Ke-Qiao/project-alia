'use client';

import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import { firstWhere } from '@/lib/collections';

export interface ChoiceOption<T extends string> {
  value: T,
  label: React.ReactNode,
  disabled?: boolean,
  title?: string
}

interface ChoiceProps<T extends string> {
  value: T,
  options: Array<ChoiceOption<T>>,
  onValueChange: (value: T) => void,
  'aria-label': string,
  size?: 'default' | 'sm' | 'lg',
  disabled?: boolean,
  className?: string
}

const NAVIGATION_KEYS = new Set(['ArrowLeft', 'ArrowRight', 'ArrowDown', 'ArrowUp', 'Home', 'End']);

function navigate(event: React.KeyboardEvent<HTMLDivElement>) {
  if (event.altKey || event.ctrlKey || event.metaKey || !(event.target instanceof HTMLButtonElement)) return;
  const { key } = event;
  if (!NAVIGATION_KEYS.has(key)) return;
  const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>(':scope > button[role="radio"]:enabled'));
  const index = items.indexOf(event.target);
  if (index === -1) return;
  event.preventDefault();
  const rtl = getComputedStyle(event.currentTarget).direction === 'rtl';
  const forward = key === 'ArrowDown' || key === (rtl ? 'ArrowLeft' : 'ArrowRight');
  let next = (index + (forward ? 1 : -1) + items.length) % items.length;
  if (key === 'Home') next = 0;
  if (key === 'End') next = items.length - 1;
  items[next].focus();
  items[next].click();
}

/** A single choice shown as the coss segmented control (关闭 / 仅预演 / 启用). */
export function Choice<T extends string>({ value, options, onValueChange, size, disabled, className, ...props }: ChoiceProps<T>) {
  const tabStop = options.some(option => !option.disabled && option.value === value)
    ? value
    : firstWhere(options, option => !option.disabled)?.value;
  return (
    <SegmentedControl aria-disabled={disabled} aria-label={props['aria-label']} className={className} onKeyDown={navigate} role="radiogroup" size={size}>
      {options.map(option => (
        <SegmentedControlItem
          aria-checked={option.value === value}
          data-checked={option.value === value ? '' : undefined}
          disabled={disabled || option.disabled}
          key={option.value}
          onClick={() => { if (option.value !== value) onValueChange(option.value); }}
          role="radio"
          tabIndex={!disabled && option.value === tabStop ? 0 : -1}
          title={option.title}
        >
          {option.label}
        </SegmentedControlItem>
      ))}
    </SegmentedControl>
  );
}
