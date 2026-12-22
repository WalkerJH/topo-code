import { createContext } from "react";

export type DiffLspAction = "definitions" | "references";

export interface DiffLspContextValue {
  repo: string;
  onLspNavigate: (
    file: string,
    line: number,
    column: number,
    action: DiffLspAction,
  ) => void;
}

export const DiffLspContext = createContext<DiffLspContextValue | null>(null);
