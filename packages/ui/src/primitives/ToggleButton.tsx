import type React from "react";
import styles from "./ToggleButton.module.css";

export type ToggleButtonVariant = "primary" | "secondary";

export interface ToggleButtonOption<T extends string = string>
  extends Omit<
    React.ComponentPropsWithoutRef<"button">,
    "type" | "role" | "aria-selected" | "onClick" | "value" | "children"
  > {
  value: T;
  label: React.ReactNode;
  icon?: React.ReactNode;
}

export interface ToggleButtonProps<T extends string = string>
  extends Omit<React.ComponentPropsWithoutRef<"div">, "onChange" | "children"> {
  options: readonly ToggleButtonOption<T>[];
  value: T;
  onChange: (value: T) => void;
  variant?: ToggleButtonVariant;
}

const variantClass: Record<ToggleButtonVariant, string | undefined> = {
  primary: styles.primary,
  secondary: styles.secondary,
};

export function ToggleButton<T extends string = string>({
  options,
  value,
  onChange,
  variant = "secondary",
  className,
  ...rest
}: ToggleButtonProps<T>) {
  const classes = [styles.track, variantClass[variant], className]
    .filter(Boolean)
    .join(" ");

  return (
    <div {...rest} role="tablist" className={classes}>
      {options.map(({ value: optionValue, label, icon, ...buttonProps }) => {
        const selected = optionValue === value;
        return (
          <button
            key={optionValue}
            {...buttonProps}
            type="button"
            role="tab"
            aria-selected={selected}
            className={styles.option}
            onClick={() => onChange(optionValue)}
          >
            {icon}
            {label}
          </button>
        );
      })}
    </div>
  );
}
