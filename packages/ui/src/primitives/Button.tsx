import React from "react";
import styles from "./Button.module.css";

export type ButtonVariant =
  | "default"
  | "primary"
  | "active"
  | "ghost"
  | "danger"
  | "warn"
  | "link";

export type ButtonSize = "md" | "xs";

export interface ButtonProps
  extends Omit<React.ComponentPropsWithoutRef<"button">, "type"> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  type?: React.ComponentPropsWithoutRef<"button">["type"];
}

const variantClass: Record<ButtonVariant, string | undefined> = {
  default: undefined,
  primary: styles.primary,
  active: styles.active,
  ghost: styles.ghost,
  danger: styles.danger,
  warn: styles.warn,
  link: styles.link,
};

const sizeClass: Record<ButtonSize, string | undefined> = {
  md: undefined,
  xs: styles.xs,
};

export const Button: React.FC<ButtonProps> = ({
  variant = "default",
  size = "md",
  type = "button",
  className,
  ...rest
}) => {
  const classes = [
    styles.btn,
    variantClass[variant],
    sizeClass[size],
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return <button type={type} className={classes} {...rest} />;
};
