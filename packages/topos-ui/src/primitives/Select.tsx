import React from "react";
import styles from "./Form.module.css";
import { Chevron } from "./Chevron";
import type { FormControlSize } from "./Input";

export interface SelectProps
  extends Omit<React.ComponentProps<"select">, "size"> {
  size?: FormControlSize;
}

export const Select: React.FC<SelectProps> = ({
  size = "md",
  className,
  disabled,
  ...rest
}) => {
  const classes = [
    styles.control,
    styles.select,
    size === "md" ? styles.md : styles.sm,
  ]
    .filter(Boolean)
    .join(" ");
  const wrapperClasses = [styles.selectWrap, className]
    .filter(Boolean)
    .join(" ");

  return (
    <span
      className={wrapperClasses}
      data-disabled={disabled ? "" : undefined}
    >
      <select className={classes} disabled={disabled} {...rest} />
      <Chevron className={styles.selectChevron} />
    </span>
  );
};
