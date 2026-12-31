import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Backend } from "./lib/session";

/** Comandos de `src-tauri/src/commands.rs`. */
export const backend: Backend = {
  readHome: () => invoke("read_home"),
  openRecent: (id) => invoke("open_recent", { id }),
  forgetRecent: (id) => invoke("forget_recent", { id }),
  chooseProject: () => invoke("choose_project"),
  closeProject: () => invoke("close_project"),
  readPage: (page) => invoke("read_page", { page }),
  explainImage: (page) => invoke("explain_image", { page }),
  pageImagePath: (page) => invoke("page_image_path", { page }),
  copyText: (text) => invoke("copy_text", { text }),
  editPage: (request) => invoke("edit_page", { request }),
  undoEdit: (step, page) => invoke("undo_edit", { step, page }),
  redoEdit: (step, page) => invoke("redo_edit", { step, page }),
};

/** El usuario quiere cerrar la ventana. */
export function onCloseRequested(handler: () => void): () => void {
  const listening = listen("close-requested", handler);
  return () => void listening.then((stop) => stop());
}

export const finishClosing = (): Promise<void> => invoke("finish_closing");
export const keepOpen = (): Promise<void> => invoke("keep_open");
