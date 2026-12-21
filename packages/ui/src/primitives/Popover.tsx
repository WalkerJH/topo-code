import type React from "react";
import styles from "./Popover.module.css";

export type PopoverPlacement = "bottom-start" | "bottom-end" | "top-start";

export interface PopoverProps extends React.ComponentPropsWithoutRef<"div"> {
  placement?: PopoverPlacement;
}

const placementClass: Record<PopoverPlacement, string> = {
  "bottom-start": styles.bottomStart,
  "bottom-end": styles.bottomEnd,
  "top-start": styles.topStart,
};

export const Popover: React.FC<PopoverProps> = ({
  placement = "bottom-start",
  className,
  ...rest
}) => {
  const classes = [styles.popover, placementClass[placement], className]
    .filter(Boolean)
    .join(" ");

  return <div className={classes} {...rest} />;
};
