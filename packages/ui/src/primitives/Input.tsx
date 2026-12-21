import type React from "react";
import styles from "./Form.module.css";

export type FormControlSize = "md" | "sm";

export interface InputProps
  extends Omit<React.ComponentProps<"input">, "size"> {
  size?: FormControlSize;
}

export const Input: React.FC<InputProps> = ({
  size = "md",
  className,
  ...rest
}) => {
  const classes = [
    styles.control,
    size === "md" ? styles.md : styles.sm,
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return <input className={classes} {...rest} />;
};
