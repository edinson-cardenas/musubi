import { expect, it, vi } from "vitest";

const calls = vi.hoisted((): [string, unknown][] => []);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: async (command: string, input?: unknown) => void calls.push([command, input]),
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));

const { backend } = await import("./backend");

it("cada operación llama a su comando de Rust", async () => {
  const step = { target: "4", seen: "x", label: "" };
  await backend.readHome();
  await backend.openRecent(3);
  await backend.forgetRecent(3);
  await backend.readPage("p");
  await backend.explainImage("p");
  await backend.pageImagePath("p");
  await backend.copyText("先輩");
  await backend.undoEdit(step, "p");
  await backend.redoEdit(step, "p");
  expect(calls).toEqual([
    ["read_home", undefined],
    ["open_recent", { id: 3 }],
    ["forget_recent", { id: 3 }],
    ["read_page", { page: "p" }],
    ["explain_image", { page: "p" }],
    ["page_image_path", { page: "p" }],
    ["copy_text", { text: "先輩" }],
    ["undo_edit", { step, page: "p" }],
    ["redo_edit", { step, page: "p" }],
  ]);
});
