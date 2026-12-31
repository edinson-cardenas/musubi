import { beforeEach, expect, it, vi } from "vitest";
import type { CreateRequest, DraftView, ImportView } from "../generated/types";
import { error, FakeBackend } from "./fake-backend";
import { Importer } from "./importer";
import { Session } from "./session";

const DRAFT: DraftView = {
  pages: "Tren 03",
  count: 3,
  name: "Tren 03",
  destination: { folder: "Manga", synced: false },
};
const REQUEST: CreateRequest = {
  name: "cap03",
  sourceLanguage: "ja",
  targetLanguage: "es-419",
};

let backend: FakeBackend;
let session: Session;
let importer: Importer;
const result = (change: Partial<ImportView> = {}): ImportView => ({
  project: backend.project(),
  reusedSeries: false,
  files: [],
  problem: null,
  ...change,
});

beforeEach(() => {
  backend = new FakeBackend();
  session = new Session(backend);
  importer = new Importer(backend, session);
});

/** Deja un proyecto preparado. */
async function prepare() {
  vi.spyOn(backend, "choosePages").mockResolvedValue(DRAFT);
  await importer.choosePages();
}

it("cerrar el selector no cambia nada", async () => {
  await importer.choosePages();
  expect(importer.snapshot().draft).toBeNull();
  await prepare();
  await importer.chooseDestination();
  expect(importer.snapshot().draft).toBe(DRAFT);
});

it("una carpeta que no sirve se explica y conserva lo elegido", async () => {
  await prepare();
  vi.spyOn(backend, "choosePages").mockRejectedValue(error("import"));
  await importer.choosePages();
  expect(importer.snapshot()).toMatchObject({ draft: DRAFT, busy: false });
  expect(importer.snapshot().error?.code).toBe("import");
});

it("crear abre el proyecto y guarda lo que hay que contar", async () => {
  await prepare();
  const files = [{ page: 3, file: "003.png" }];
  const create = vi.spyOn(backend, "createProject");
  create.mockResolvedValue(result({ files, reusedSeries: true }));
  await importer.create(REQUEST);
  expect(create).toHaveBeenCalledWith(REQUEST);
  expect(session.snapshot().project?.name).toBe("cap01");
  expect(session.snapshot().page?.id).toBe("pagina-1");
  expect(session.snapshot().entry).toBe("pages");
  expect(importer.snapshot()).toEqual({
    draft: null,
    error: null,
    busy: false,
    progress: null,
    outcome: { files, reusedSeries: true, problem: null },
  });
  importer.dismiss();
  expect(importer.snapshot().outcome).toBeNull();
});

it("si no se llegó a crear, el formulario sigue abierto", async () => {
  await prepare();
  // Cancelado antes de crear nada.
  await importer.create(REQUEST);
  expect(importer.snapshot()).toMatchObject({ draft: DRAFT, error: null, busy: false });
  vi.spyOn(backend, "createProject").mockRejectedValue(error("rejected"));
  await importer.create(REQUEST);
  expect(importer.snapshot()).toMatchObject({ draft: DRAFT, progress: null });
  expect(importer.snapshot().error?.code).toBe("rejected");
  expect(session.snapshot().project).toBeNull();
});

it("no anuncia el resultado mientras sigue ocupado", async () => {
  await prepare();
  vi.spyOn(backend, "createProject").mockResolvedValue(result());
  const seen: { busy: boolean; outcome: unknown }[] = [];
  importer.subscribe(() => {
    const { busy, outcome } = importer.snapshot();
    seen.push({ busy, outcome });
  });
  await importer.create(REQUEST);
  expect(seen.filter(({ busy, outcome }) => busy && outcome !== null)).toEqual([]);
  expect(seen.some(({ busy, outcome }) => !busy && outcome !== null)).toBe(true);
});

it("durante la importación se ve el avance y solo se puede cancelar", async () => {
  await prepare();
  let finish = (_: ImportView) => {};
  vi.spyOn(backend, "createProject").mockReturnValue(
    new Promise((resolve) => (finish = resolve)),
  );
  const cancel = vi.spyOn(backend, "cancelWork");
  const creating = importer.create(REQUEST);
  expect(importer.snapshot().progress).toEqual({ settled: 0, total: 0, cancelling: false });
  importer.step({ settled: 1, total: 3 });
  expect(importer.snapshot().progress).toEqual({ settled: 1, total: 3, cancelling: false });
  // Ni otra importación ni cerrar el formulario.
  await importer.complete();
  importer.dismiss();
  expect(importer.snapshot()).toMatchObject({ draft: DRAFT, busy: true });
  importer.cancel();
  importer.cancel();
  expect(cancel).toHaveBeenCalledTimes(1);
  expect(importer.snapshot().progress?.cancelling).toBe(true);
  // Si Rust sigue importando es que no le llegó.
  importer.step({ settled: 2, total: 3 });
  expect(cancel).toHaveBeenCalledTimes(2);
  finish(result());
  await creating;
  expect(importer.snapshot().progress).toBeNull();
  // Un aviso atrasado no vuelve a abrir la ventana.
  importer.step({ settled: 3, total: 3 });
  expect(importer.snapshot().progress).toBeNull();
  importer.cancel();
  expect(cancel).toHaveBeenCalledTimes(2);
});

it("completar no cambia la página que se ve", async () => {
  await session.open();
  await session.show("pagina-2");
  const project = backend.project();
  const pages = project.pages.map((page) => ({ ...page, unavailable: null }));
  const problem = error("import");
  vi.spyOn(backend, "completeImport").mockResolvedValue(
    result({ project: { ...project, pages }, problem }),
  );
  await importer.complete();
  expect(session.snapshot().project?.pages.every((page) => !page.unavailable)).toBe(true);
  expect(session.snapshot().page?.id).toBe("pagina-2");
  expect(importer.snapshot().outcome?.problem).toBe(problem);
});

it("al completar un proyecto sin páginas se lee la primera", async () => {
  const project = backend.project();
  await session.adopt({ ...project, pages: [] });
  expect(session.snapshot().page).toBeNull();
  vi.spyOn(backend, "completeImport").mockResolvedValue(result());
  await importer.complete();
  expect(session.snapshot().page?.id).toBe("pagina-1");
});

it("para cerrar la ventana cancela una vez y espera a que Rust conteste", async () => {
  await prepare();
  let finish = (_: ImportView) => {};
  vi.spyOn(backend, "createProject").mockReturnValue(
    new Promise((resolve) => (finish = resolve)),
  );
  const cancel = vi.spyOn(backend, "cancelWork");
  void importer.create(REQUEST);
  const closed = vi.fn();
  void importer.finish().then(closed);
  const again = importer.finish();
  expect(cancel).toHaveBeenCalledTimes(1);
  await Promise.resolve();
  expect(closed).not.toHaveBeenCalled();
  finish(result());
  await again;
  expect(closed).toHaveBeenCalledTimes(1);
  expect(importer.snapshot().busy).toBe(false);
  // Sin nada en marcha no hay que esperar.
  await importer.finish();
  expect(cancel).toHaveBeenCalledTimes(1);
});

it("si se cancela con el selector abierto, la importación no llega a seguir", async () => {
  let finish = (_: ImportView) => {};
  vi.spyOn(backend, "completeImport").mockReturnValue(
    new Promise((resolve) => (finish = resolve)),
  );
  const cancel = vi.spyOn(backend, "cancelWork");
  const completing = importer.complete();
  importer.cancel();
  // Todavía no hay nada que parar en Rust.
  expect(cancel).not.toHaveBeenCalled();
  importer.step({ settled: 0, total: 0 });
  expect(cancel).toHaveBeenCalledTimes(1);
  expect(importer.snapshot().progress?.cancelling).toBe(true);
  finish(result());
  await completing;
  // La siguiente empieza sin cancelar.
  void importer.complete();
  importer.step({ settled: 0, total: 3 });
  expect(importer.snapshot().progress?.cancelling).toBe(false);
});

it("un proyecto creado que no se abre retira el formulario y se explica", async () => {
  await prepare();
  vi.spyOn(backend, "createProject").mockRejectedValue(error("unopened"));
  await importer.create(REQUEST);
  expect(importer.snapshot()).toMatchObject({ draft: null, busy: false });
  expect(importer.snapshot().error?.code).toBe("unopened");
});
