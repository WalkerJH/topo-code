import type React from "react";
import styles from "./Form.module.css";

export interface TextareaProps extends React.ComponentProps<"textarea"> {}

export const Textarea: React.FC<TextareaProps> = ({ className, ...rest }) => {
  const classes = [styles.control, styles.textarea, className]
    .filter(Boolean)
    .join(" ");

  return <textarea className={classes} {...rest} />;
};
