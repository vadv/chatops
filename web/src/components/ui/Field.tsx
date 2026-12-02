import type { ReactNode } from 'react';

export function Field({
  label,
  hint,
  children,
  as = 'label',
}: {
  label: ReactNode;
  hint?: ReactNode;
  children: ReactNode;
  /** A `label` names the first control inside it — so a field whose content is buttons,
   * or whose name carries a button before the control, is a `div`. */
  as?: 'label' | 'div';
}) {
  const Tag = as;
  return (
    <Tag className="field">
      <span className="field-label">
        {label}
        {hint && <span className="field-hint">{hint}</span>}
      </span>
      {children}
    </Tag>
  );
}
