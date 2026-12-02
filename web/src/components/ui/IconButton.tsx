import type { ButtonHTMLAttributes, ReactNode } from 'react';
import { cx } from '../../lib/cx';

interface Props extends ButtonHTMLAttributes<HTMLButtonElement> {
  label: string;
  icon: ReactNode;
  active?: boolean;
  danger?: boolean;
  size?: 's' | 'm';
}

/** A square button that only holds an icon; the label is for tooltips and screen readers. */
export function IconButton({ label, icon, active, danger, size = 'm', className, type = 'button', ...rest }: Props) {
  return (
    <button
      type={type}
      className={cx('icon-btn', `icon-btn-${size}`, active && 'on', danger && 'danger', className)}
      aria-label={label}
      data-tip={label}
      {...rest}
    >
      {icon}
    </button>
  );
}
