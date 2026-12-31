import type { RegionKind } from "../generated/types";
import { KINDS } from "./kinds";

export type Tool = "select" | "region" | "contour" | "panel" | "pan";

export type Action =
  | { type: "tool"; tool: Tool }
  | { type: "kind"; kind: RegionKind }
  | { type: "page"; step: 1 | -1 }
  | { type: "zoom"; to: "fit" | "actual" | "in" | "out" }
  /** Muestra u oculta los paneles. */
  | { type: "panels" }
  | { type: "undo" | "redo" | "remove" | "removeLast" | "confirm" | "cancel" };

/** Lo que se lee de un `KeyboardEvent`. */
export interface KeyPress {
  key: string;
  code: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
}

const TOOL_KEYS: Record<string, Tool> = {
  v: "select",
  m: "region",
  p: "contour",
  k: "panel",
  h: "pan",
};

const PLAIN: Record<string, Action> = {
  Delete: { type: "remove" },
  Backspace: { type: "removeLast" },
  Enter: { type: "confirm" },
  Escape: { type: "cancel" },
  PageUp: { type: "page", step: -1 },
  PageDown: { type: "page", step: 1 },
};

const WITH_CONTROL: Record<string, Action> = {
  "0": { type: "zoom", to: "fit" },
  "1": { type: "zoom", to: "actual" },
  "+": { type: "zoom", to: "in" },
  "=": { type: "zoom", to: "in" },
  "-": { type: "zoom", to: "out" },
  z: { type: "undo" },
  y: { type: "redo" },
};

/** Acción de una tecla, si tiene alguna. */
export function actionFor(press: KeyPress): Action | null {
  if (press.altKey) return null;
  const key = press.key.length === 1 ? press.key.toLowerCase() : press.key;
  if (press.ctrlKey || press.metaKey) {
    if (key === "z" && press.shiftKey) return { type: "redo" };
    return WITH_CONTROL[key] ?? digit(press.code, WITH_CONTROL) ?? null;
  }
  const plain = PLAIN[key];
  if (plain) return plain;
  if (press.shiftKey) return null;
  const tool = TOOL_KEYS[key];
  if (tool) return { type: "tool", tool };
  if (key === "f") return { type: "panels" };
  const kind = KINDS.find((info) => info.key === key || press.code === `Digit${info.key}`);
  return kind ? { type: "kind", kind: kind.kind } : null;
}

/** En algunos teclados los números necesitan Mayús. */
function digit(code: string, actions: Record<string, Action>): Action | undefined {
  return code.startsWith("Digit") ? actions[code.slice(5)] : undefined;
}

/** El foco está donde se escribe, así que las teclas son del texto. */
export function isTyping(target: EventTarget | null): boolean {
  const element = target as { tagName?: string; isContentEditable?: boolean } | null;
  return (
    element?.isContentEditable === true ||
    ["INPUT", "TEXTAREA", "SELECT"].includes(element?.tagName ?? "")
  );
}

/** Intro y espacio activan el control que tiene el foco. */
export function isControl(target: EventTarget | null): boolean {
  return ["BUTTON", "A"].includes((target as { tagName?: string } | null)?.tagName ?? "");
}
