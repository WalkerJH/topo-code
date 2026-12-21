import { ChevronDown, ChevronRight } from "lucide-react";
import type React from "react";
import styles from "./Chevron.module.css";

export interface ChevronProps extends React.ComponentPropsWithoutRef<"span"> {
  open?: boolean;
}

export const Chevron: React.FC<ChevronProps> = ({
  open = true,
  className,
  ...rest
}) => {
  const classes = [styles.chevron, className].filter(Boolean).join(" ");

  return (
    <span aria-hidden="true" className={classes} {...rest}>
      {open ? <ChevronDown size="1em" /> : <ChevronRight size="1em" />}
    </span>
  );
};
