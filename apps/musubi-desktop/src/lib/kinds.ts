import type { RegionKind } from "../generated/types";

export interface KindInfo {
  kind: RegionKind;
  label: string;
  /** Tecla que lo elige. */
  key: string;
  /** Color de su trazo sobre la página, igual en los dos temas. */
  color: string;
}

export const KINDS: readonly KindInfo[] = [
  { kind: "dialogueBubble", label: "Diálogo", key: "1", color: "#0f766e" },
  { kind: "thoughtBubble", label: "Pensamiento", key: "2", color: "#6d4bb0" },
  { kind: "narrationBox", label: "Narración", key: "3", color: "#8a5200" },
  { kind: "sfxFloating", label: "Onomatopeya", key: "4", color: "#a8327d" },
  { kind: "backgroundText", label: "Texto de fondo", key: "5", color: "#4c6a17" },
  { kind: "ignore", label: "Descartada", key: "6", color: "#5b5f66" },
];

export const PANEL_COLOR = "#33415c";
export const SELECTION_COLOR = "#0b7bab";
export const ORDER_COLOR = "#d3352b";
export const PROBLEM_COLOR = "#b45309";
/** Lo que propone el detector y espera una decisión. */
export const PROPOSAL_COLOR = "#e08600";

const BY_KIND = new Map(KINDS.map((info) => [info.kind, info]));

export const kindInfo = (kind: RegionKind): KindInfo => BY_KIND.get(kind) ?? KINDS[0]!;
