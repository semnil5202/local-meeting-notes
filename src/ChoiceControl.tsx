import type { ComponentPropsWithRef } from 'react';
import Icon from './Icon';

type ChoiceControlProps = Omit<ComponentPropsWithRef<'input'>, 'type' | 'className'> & {
  type: 'radio' | 'checkbox';
};

export default function ChoiceControl({ type, ...inputProps }: ChoiceControlProps) {
  return (
    <span className="choice-control">
      <input {...inputProps} className="choice-input" type={type} />
      <span className="choice-indicator" aria-hidden="true">
        {type === 'checkbox' && <Icon name="check" />}
      </span>
    </span>
  );
}
