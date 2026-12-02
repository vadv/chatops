import type { ButtonHTMLAttributes, ReactNode } from 'react';
import { cx } from '../../lib/cx';

type Variant = 'primary' | 'default' | 'ghost' | 'danger';
type Size = 's' | 'm';

interface Props extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
  size?: Size;
  icon?: ReactNode;
}

export function Button({ variant = 'default', size = 'm', icon, className, children, type = 'button', ...rest }: Props) {
  return (
    <button type={type} className={cx('btn', `btn-${variant}`, `btn-${size}`, className)} {...rest}>
      {icon && <span className="btn-icon">{icon}</span>}
      {children}
    </button>
  );
}
