import { beforeEach, expect, it, vi } from "vitest";
import type { DetectView } from "../generated/types";
import { Detector } from "./detector";
import { create, error, FakeBackend } from "./fake-backend";
import { Session } from "./session";

let backend: FakeBackend;
let session: Session;
let detector: Detector;
const result = (change: Partial<DetectView> = {}): DetectView => ({
  project: backend.project(),
  cancelled: false,
  changed: true,
  failed: [],
  tooLarge: [],
  problems: [],
  ...change,
});

beforeEach(async () => {
  backend = new FakeBackend();
  session = new Session(backend);
  detector = new Detector(backend, session);
  await session.open();
});

it("al terminar se ve lo detectado en la página abierta y se cuenta cómo fue", async () => {
  await session.show("pagina-2");
  const problems = [error("model")];
  vi.spyOn(backend, "detect").mockImplementation(async () => {
    backend.changeElsewhere("pagina-2");
    const project = backend.project();
    const pages = project.pages.map((page) => ({ ...page, regions: 1 }));
    return result({ project: { ...project, pages }, failed: [1], problems });
  });
  await detector.detect();
  const { page, project, notice } = session.snapshot();
  expect(page?.id).toBe("pagina-2");
  expect(page?.regions).toHaveLength(1);
  expect(project?.pages[0]?.regions).toBe(1);
  expect(notice).toBeNull();
  expect(detector.snapshot()).toEqual({
    error: null,
    busy: false,
    progress: null,
    outcome: { cancelled: false, changed: true, failed: [1], tooLarge: [], problems },
  });
  // Con las revisiones nuevas se puede seguir editando.
  session.edit(create(1));
  expect(await session.settle()).toBe(true);
});

it("mientras detecta se ve por dónde va y solo se puede cancelar", async () => {
  let finish = (_: DetectView) => {};
  const detect = vi.spyOn(backend, "detect");
  detect.mockReturnValue(new Promise((resolve) => (finish = resolve)));
  const cancel = vi.spyOn(backend, "cancelWork");
  const detecting = detector.detect();
  const start = { stage: "balloons", settled: 0, total: 0, cancelling: false };
  expect(detector.snapshot().progress).toEqual(start);
  detector.step({ stage: "texts", settled: 2, total: 9 });
  expect(detector.snapshot().progress).toMatchObject({ stage: "texts", settled: 2, total: 9 });
  await detector.detect();
  expect(detect).toHaveBeenCalledTimes(1);
  const closed = vi.fn();
  const closing = detector.finish().then(closed);
  expect(cancel).toHaveBeenCalledTimes(1);
  expect(detector.snapshot().progress).toMatchObject({ settled: 2, cancelling: true });
  await Promise.resolve();
  expect(closed).not.toHaveBeenCalled();
  finish(result({ cancelled: true }));
  await Promise.all([detecting, closing]);
  expect(detector.snapshot()).toMatchObject({ progress: null, outcome: { cancelled: true } });
  detector.dismiss();
  expect(detector.snapshot().outcome).toBeNull();
});

it("al empezar otra detección no se anuncia el resultado anterior", async () => {
  await detector.detect();
  expect(detector.snapshot().outcome).not.toBeNull();
  const seen: { busy: boolean; outcome: unknown }[] = [];
  detector.subscribe(() => {
    const { busy, outcome } = detector.snapshot();
    seen.push({ busy, outcome });
  });
  let finish = (_: DetectView) => {};
  vi.spyOn(backend, "detect").mockReturnValue(new Promise((resolve) => (finish = resolve)));
  const detecting = detector.detect();
  finish(result());
  await detecting;
  expect(seen.filter(({ busy, outcome }) => busy && outcome !== null)).toEqual([]);
  expect(seen.some(({ busy, outcome }) => !busy && outcome !== null)).toBe(true);
});

it("si no se puede empezar se explica, sin dejar el resultado anterior", async () => {
  await detector.detect();
  expect(detector.snapshot().outcome).not.toBeNull();
  vi.spyOn(backend, "detect").mockRejectedValue(error("busy"));
  await detector.detect();
  expect(detector.snapshot()).toMatchObject({ busy: false, progress: null, outcome: null });
  expect(detector.snapshot().error?.code).toBe("busy");
});
