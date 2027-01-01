import { describe, expect, it } from "vitest";
import { actionFor, isControl, isTyping, type KeyPress } from "./shortcuts";

const press = (key: string, more: Partial<KeyPress> = {}): KeyPress => ({
  key,
  code: "",
  ctrlKey: false,
  metaKey: false,
  altKey: false,
  shiftKey: false,
  ...more,
});
const target = (tagName: string) => ({ tagName }) as unknown as EventTarget;

describe("atajos", () => {
  it("eligen herramienta, también con Bloq Mayús", () => {
    for (const [key, tool] of [
      ["v", "select"],
      ["M", "region"],
      ["p", "contour"],
      ["k", "panel"],
      ["h", "pan"],
    ] as const) {
      expect(actionFor(press(key))).toEqual({ type: "tool", tool });
    }
  });

  it("ocultan los paneles", () => {
    expect(actionFor(press("f"))).toEqual({ type: "panels" });
    expect(actionFor(press("f", { ctrlKey: true }))).toBeNull();
  });

  it("distinguen el tipo del zoom por Ctrl", () => {
    expect(actionFor(press("1", { code: "Digit1" }))).toEqual({
      type: "kind",
      kind: "dialogueBubble",
    });
    expect(actionFor(press("1", { ctrlKey: true }))).toEqual({ type: "zoom", to: "actual" });
    expect(actionFor(press("à", { ctrlKey: true, code: "Digit0" }))).toEqual({
      type: "zoom",
      to: "fit",
    });
  });

  it("deshacen y rehacen", () => {
    expect(actionFor(press("z", { ctrlKey: true }))).toEqual({ type: "undo" });
    expect(actionFor(press("Z", { ctrlKey: true, shiftKey: true }))).toEqual({ type: "redo" });
  });

  it("cambian de página, confirman, cancelan y quitan", () => {
    expect(actionFor(press("PageDown"))).toEqual({ type: "page", step: 1 });
    expect(actionFor(press("PageUp"))).toEqual({ type: "page", step: -1 });
    expect(actionFor(press("Enter"))).toEqual({ type: "confirm" });
    expect(actionFor(press("Escape"))).toEqual({ type: "cancel" });
    expect(actionFor(press("Delete"))).toEqual({ type: "remove" });
    expect(actionFor(press("Backspace"))).toEqual({ type: "removeLast" });
  });

  it("dejan pasar lo demás", () => {
    expect(actionFor(press("m", { ctrlKey: true }))).toBeNull();
    expect(actionFor(press("v", { altKey: true }))).toBeNull();
    expect(actionFor(press("q"))).toBeNull();
  });

  it("no actúan mientras se escribe", () => {
    expect(isTyping(target("TEXTAREA"))).toBe(true);
    expect(isTyping(target("INPUT"))).toBe(true);
    expect(isTyping(target("BUTTON"))).toBe(false);
    expect(isTyping(null)).toBe(false);
    expect(isControl(target("BUTTON"))).toBe(true);
  });
});
