import type React from "react";
import styles from "./ErrorBanner.module.css";

export type ErrorBannerVariant = "block" | "strip" | "text";

export interface ErrorBannerProps
  extends React.ComponentPropsWithoutRef<"div"> {
  variant?: ErrorBannerVariant;
}

export const ErrorBanner: React.FC<ErrorBannerProps> = ({
  variant = "block",
  className,
  ...rest
}) => {
  const classes = [
    styles.errorBanner,
    variant === "strip"
      ? styles.strip
      : variant === "text"
        ? styles.text
        : undefined,
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return <div className={classes} {...rest} />;
};
