import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { DetectStep, ImportStep, InstallStep } from "./generated/types";
import type { Backend } from "./lib/session";

/** Comandos de `src-tauri/src/commands.rs`. */
export const backend: Backend = {
  readHome: () => invoke("read_home"),
  openRecent: (id) => invoke("open_recent", { id }),
  forgetRecent: (id) => invoke("forget_recent", { id }),
  chooseProject: () => invoke("choose_project"),
  choosePages: () => invoke("choose_pages"),
  chooseDestination: () => invoke("choose_destination"),
  createProject: (request) => invoke("create_project", { request }),
  completeImport: () => invoke("complete_import"),
  readModels: () => invoke("read_models"),
  planModels: () => invoke("plan_models"),
  installModels: () => invoke("install_models"),
  detect: () => invoke("detect"),
  cancelWork: () => invoke("cancel_work"),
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

/** Una importación ha guardado otra página. */
export const onImportStep = (handler: (step: ImportStep) => void): (() => void) =>
  onStep("import-progress", handler);

/** Una detección ha avanzado. */
export const onDetectStep = (handler: (step: DetectStep) => void): (() => void) =>
  onStep("detect-progress", handler);

/** Se ha descargado algo más de los modelos. */
export const onInstallStep = (handler: (step: InstallStep) => void): (() => void) =>
  onStep("install-progress", handler);

function onStep<Step>(event: string, handler: (step: Step) => void): () => void {
  const listening = listen<Step>(event, ({ payload }) => handler(payload));
  return () => void listening.then((stop) => stop());
}

export const finishClosing = (): Promise<void> => invoke("finish_closing");
export const keepOpen = (): Promise<void> => invoke("keep_open");
