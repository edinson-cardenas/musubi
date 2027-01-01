import type {
  Bounds,
  CommandError,
  ConflictView,
  DetectView,
  DraftView,
  EditRequest,
  EditResult,
  Geometry,
  HistoryStep,
  HomeView,
  ImportView,
  ModelsView,
  PageEdit,
  PageView,
  PanelView,
  ProjectView,
  RecentProject,
  RegionView,
  Shape,
} from "../generated/types";
import type { Backend } from "./session";

interface Content {
  regions: RegionView[];
  panels: PanelView[];
  conflicts: ConflictView[];
}

/** Edición guardada, con la página antes y después de ella. */
interface Entry {
  target: string;
  page: string;
  before: Content;
  after: Content;
  created: string | null;
}

/**
 * Rust de mentira. Guarda en memoria, comprueba las revisiones y tiene un solo
 * historial para todo el proyecto. No usa el código que prueban sus pruebas.
 */
export class FakeBackend implements Backend {
  /** Páginas guardadas. */
  readonly saved = new Map<string, Content & { number: number; revision: bigint }>();
  /** Ediciones recibidas, con la página a la que iban. */
  requests: { page: string; edit: PageEdit }[] = [];
  /** Pasos del historial recibidos. */
  travels: ("undo" | "redo")[] = [];
  /** Errores de las próximas ediciones, en orden. */
  errors: CommandError[] = [];
  /** Errores de las próximas lecturas, también la que sigue a una edición. */
  readErrors: CommandError[] = [];
  /** Ediciones guardadas, en orden. */
  accepted: PageEdit[] = [];
  /** Proyectos recientes que se pidió abrir. */
  recentsOpened: number[] = [];
  /** Errores de las próximas aperturas desde la lista. */
  openErrors: CommandError[] = [];
  /** El proyecto está en OneDrive. */
  synced = false;
  /** El selector de proyectos se cierra sin elegir ninguno. */
  cancelled = false;
  /** Detiene los cambios hasta que se resuelva. */
  gate: Promise<void> = Promise.resolve();
  /** Detiene la lectura de páginas. */
  reading: Promise<void> = Promise.resolve();
  /** Detiene el selector de proyectos. */
  choosing: Promise<void> = Promise.resolve();
  #undo: Entry[] = [];
  #redo: Entry[] = [];
  #ids = 0;
  #targets = 0;

  constructor() {
    for (const number of [1, 2]) {
      const revision = 9_007_199_254_740_993n;
      this.saved.set(`pagina-${number}`, { number, revision, regions: [], panels: [], conflicts: [] });
    }
  }

  /** Lo que hay guardado en una página. */
  content(id: string): Content {
    const { regions, panels, conflicts } = this.#page(id);
    return structuredClone({ regions, panels, conflicts });
  }

  /** Otro programa añade una región. */
  changeElsewhere(id: string) {
    this.#apply(id, create(1));
  }

  async readHome(): Promise<HomeView> {
    return { version: "0.0.0", recents: [] };
  }

  async openRecent(id: number): Promise<ProjectView> {
    this.recentsOpened.push(id);
    await this.choosing;
    const error = this.openErrors.shift();
    if (error) throw error;
    return this.project();
  }

  async forgetRecent(): Promise<RecentProject[]> {
    return [];
  }

  async chooseProject(): Promise<ProjectView | null> {
    await this.choosing;
    return this.cancelled ? null : this.project();
  }

  project(): ProjectView {
    const pages = [...this.saved].map(([id, { number }]) => ({
      id,
      number,
      regions: 0,
      panels: 0,
      conflicts: 0,
      image: `imagen-${number}`,
      size: { width: 400, height: 600 },
      notice: null,
      unavailable: null,
    }));
    const unavailable = { reason: "Falta", recovery: "repeat" as const };
    const missing = {
      id: "falta",
      number: 3,
      regions: 0,
      panels: 0,
      conflicts: 0,
      image: null,
      size: null,
      notice: null,
      unavailable,
    };
    return { name: "cap01", sourceLanguage: "ja", pages: [...pages, missing], synced: this.synced };
  }

  async choosePages(): Promise<DraftView | null> {
    return null;
  }

  async chooseDestination(): Promise<DraftView | null> {
    return null;
  }

  async createProject(): Promise<ImportView | null> {
    return null;
  }

  async completeImport(): Promise<ImportView | null> {
    return null;
  }

  async readModels(): Promise<ModelsView> {
    return { missing: [], megabytes: 0 };
  }

  async planModels(): Promise<ModelsView | null> {
    return this.readModels();
  }

  async installModels(): Promise<boolean> {
    return true;
  }

  async detect(): Promise<DetectView> {
    return {
      project: this.project(),
      cancelled: false,
      changed: true,
      failed: [],
      tooLarge: [],
      problems: [],
    };
  }

  async cancelWork() {}

  async closeProject() {}

  async explainImage() {}

  async pageImagePath(page: string): Promise<string> {
    return `C:\\proyecto.musubi\\pages\\${page}\\assets\\imagen`;
  }

  async copyText() {}

  async readPage(id: string): Promise<PageView> {
    await this.reading;
    return this.#read(id);
  }

  async editPage({ page, seen, edit }: EditRequest): Promise<EditResult> {
    this.requests.push({ page, edit });
    await this.gate;
    const failure = this.errors.shift();
    if (failure) throw failure;
    if (seen.pages[page] !== this.#page(page).revision.toString()) throw error("stale");
    const created = this.#apply(page, edit);
    this.accepted.push(edit);
    return this.#result(page, created);
  }

  undoEdit(step: HistoryStep, shown: string): Promise<EditResult> {
    return this.#travel("undo", step, shown);
  }

  redoEdit(step: HistoryStep, shown: string): Promise<EditResult> {
    return this.#travel("redo", step, shown);
  }

  async #travel(type: "undo" | "redo", step: HistoryStep, shown: string): Promise<EditResult> {
    this.travels.push(type);
    await this.gate;
    const [from, to] = type === "undo" ? [this.#undo, this.#redo] : [this.#redo, this.#undo];
    const entry = from.at(-1);
    if (!entry || entry.target !== step.target) throw error("stale");
    this.#page(shown);
    from.pop();
    to.push(entry);
    this.#save(entry.page, type === "undo" ? entry.before : entry.after);
    return this.#result(entry.page, type === "redo" ? entry.created : null);
  }

  #page(id: string) {
    const page = this.saved.get(id);
    if (!page) throw error("missing");
    return page;
  }

  #result(pageId: string, created: string | null): EditResult {
    try {
      return { pageId, page: this.#read(pageId), created };
    } catch {
      return { pageId, page: null, created };
    }
  }

  #read(id: string): PageView {
    const failure = this.readErrors.shift();
    if (failure) throw failure;
    const { number, revision } = this.#page(id);
    const step = (entry: Entry | undefined): HistoryStep | null =>
      entry ? { target: entry.target, seen: "", label: entry.page } : null;
    return {
      id,
      number,
      width: 400,
      height: 600,
      image: `imagen-${number}`,
      ...this.content(id),
      revisions: { chapter: "1", pages: { [id]: revision.toString() } },
      history: { undo: step(this.#undo.at(-1)), redo: step(this.#redo.at(-1)) },
    };
  }

  #save(id: string, content: Content) {
    const page = this.#page(id);
    this.saved.set(id, { ...page, ...structuredClone(content), revision: page.revision + 1n });
  }

  #apply(page: string, edit: PageEdit): string | null {
    const before = this.content(page);
    const after = this.content(page);
    const created = this.#change(after, edit);
    this.#undo.push({ target: String(++this.#targets), page, before, after, created });
    this.#redo = [];
    this.#save(page, after);
    return created;
  }

  #change({ regions, panels, conflicts }: Content, edit: PageEdit): string | null {
    const find = <T extends { id: string }>(items: T[], id: string): T => {
      const item = items.find((other) => other.id === id);
      if (!item) throw error("missing");
      return item;
    };
    const reorder = <T extends { id: string }>(items: T[], ids: string[]) => {
      if (ids.length !== items.length) throw error("rejected");
      items.splice(0, items.length, ...ids.map((id) => find([...items], id)));
    };
    switch (edit.type) {
      case "createRegion": {
        const id = `id-${++this.#ids}`;
        const geometry = saved(edit.shape);
        regions.push({ id, kind: edit.kind, geometry, sourceText: { state: "unset" } });
        return id;
      }
      case "createPanel": {
        const id = `id-${++this.#ids}`;
        panels.push({ id, geometry: saved(edit.shape) });
        return id;
      }
      case "setRegionShape":
        find(regions, edit.region).geometry = saved(edit.shape);
        return null;
      case "setPanelShape":
        find(panels, edit.panel).geometry = saved(edit.shape);
        return null;
      case "setRegionKind":
        find(regions, edit.region).kind = edit.kind;
        return null;
      case "setSourceText":
        find(regions, edit.region).sourceText =
          edit.text === null ? { state: "cleared" } : { state: "set", text: edit.text };
        return null;
      case "orderRegions":
        reorder(regions, edit.regions);
        return null;
      case "orderPanels":
        reorder(panels, edit.panels);
        return null;
      case "archiveRegion":
        regions.splice(regions.indexOf(find(regions, edit.region)), 1);
        for (const conflict of conflicts.splice(0)) {
          const existing = conflict.existing.filter((id) => id !== edit.region);
          if (existing.length > 0) conflicts.push({ ...conflict, existing });
        }
        return null;
      case "archivePanel":
        panels.splice(panels.indexOf(find(panels, edit.panel)), 1);
        return null;
      case "resolveRegionConflict": {
        const index = conflicts.findIndex(({ existing }) => existing.includes(edit.region));
        const [conflict] = index < 0 ? [] : conflicts.splice(index, 1);
        if (!conflict) throw error("missing");
        if (edit.resolution === "keep") return null;
        for (const id of conflict.existing) regions.splice(regions.indexOf(find(regions, id)), 1);
        const ids = conflict.proposals.map((geometry) => {
          const id = `id-${++this.#ids}`;
          regions.push({ id, kind: "dialogueBubble", geometry, sourceText: { state: "unset" } });
          return id;
        });
        return ids[0] ?? null;
      }
      case "resolvePanelConflict":
        throw error("rejected");
    }
  }
}

function saved(shape: Shape): Geometry {
  if (shape.type === "box") return { bbox: shape.bbox, contour: null };
  const xs = shape.points.map(({ x }) => x);
  const ys = shape.points.map(({ y }) => y);
  const [x, y] = [Math.min(...xs), Math.min(...ys)];
  const bbox: Bounds = { x, y, width: Math.max(...xs) - x, height: Math.max(...ys) - y };
  return { bbox, contour: shape.points };
}

export const error = (code: CommandError["code"]): CommandError => ({
  code,
  message: code,
  hint: null,
});

export const box = (x: number) => ({
  type: "box" as const,
  bbox: { x, y: 0, width: 10, height: 10 },
});

export const create = (x: number): PageEdit => ({
  type: "createRegion",
  kind: "dialogueBubble",
  shape: box(x),
});
