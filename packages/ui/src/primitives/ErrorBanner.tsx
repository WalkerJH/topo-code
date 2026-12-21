import type React from "react";
import styles from "./ErrorBanner.module.css";

export type ErrorBannerTone = "error" | "warning";
export type ErrorBannerVariant = "block" | "strip" | "text";

export interface ErrorBannerProps
  extends React.ComponentPropsWithoutRef<"div"> {
  tone?: ErrorBannerTone;
  variant?: ErrorBannerVariant;
}

export const ErrorBanner: React.FC<ErrorBannerProps> = ({
  tone = "error",
  variant = "block",
  className,
  ...rest
}) => {
  const classes = [
    styles.errorBanner,
    tone === "warning" ? styles.warning : undefined,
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
