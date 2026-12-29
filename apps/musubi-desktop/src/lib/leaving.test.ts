import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { create, error, FakeBackend } from "./fake-backend";
import { Leaving } from "./leaving";
import { Session } from "./session";

/** La ventana de Rust: pasados 5 s, otro intento cierra sin esperar. */
class FakeWindow {
  asked: number | null = null;
  closed: "finished" | "forced" | null = null;

  request(second: number) {
    this.asked ??= second;
    if (second - this.asked >= 5) this.closed ??= "forced";
    else leaving.close();
  }
}

let backend: FakeBackend;
let session: Session;
let frame: FakeWindow;
let leaving: Leaving;
let questions: { title: string; answer: (confirmed: boolean) => void }[];

/** Deja que avancen las promesas pendientes, y el reloj si hace falta. */
const turn = (milliseconds = 0) => vi.advanceTimersByTimeAsync(milliseconds);

afterEach(() => void vi.useRealTimers());

beforeEach(async () => {
  vi.useFakeTimers();
  backend = new FakeBackend();
  session = new Session(backend);
  await session.open();
  questions = [];
  frame = new FakeWindow();
  leaving = new Leaving({
    session,
    commit: () => {},
    ask: ({ title }, signal) =>
      new Promise((resolve) => {
        const question = { title, answer: resolve };
        questions.push(question);
        signal?.addEventListener("abort", () => {
          questions = questions.filter((other) => other !== question);
          resolve(false);
        });
      }),
    keepOpen: () => (frame.asked = null),
    finishClosing: async () => void (frame.closed ??= "finished"),
    onBusy: () => {},
  });
});

function hold(): () => void {
  let release = () => {};
  backend.gate = new Promise((resolve) => (release = resolve));
  return release;
}

const drawing = () => session.setDraft({ points: [{ x: 1, y: 1 }], region: null });

describe("cierre de la ventana", () => {
  it("con una pregunta abierta, insistir no cierra, ni la repite, ni la contesta", async () => {
    drawing();
    frame.request(0);
    await turn();
    for (const second of [6, 7, 20]) {
      frame.request(second);
      await turn();
    }
    expect(frame.closed).toBeNull();
    expect(questions).toHaveLength(1);
    expect(session.snapshot().draft).not.toBeNull();
    questions[0]!.answer(true);
    await turn();
    expect(frame.closed).toBe("finished");
  });

  it("lo mismo si el cambio no se pudo guardar, y volver conserva el cambio", async () => {
    backend.errors.push(error("storage"));
    session.edit(create(20));
    frame.request(0);
    await turn();
    frame.request(6);
    await turn();
    expect(questions).toHaveLength(1);
    questions[0]!.answer(false);
    await turn();
    expect(frame.closed).toBeNull();
    expect(session.snapshot().saving).toBe("failed");
  });

  it("vale también para la pregunta de un cambio de página", async () => {
    drawing();
    const left = leaving.leave();
    await turn();
    frame.request(0);
    frame.request(6);
    questions[0]!.answer(false);
    expect(await left).toBe(false);
    await turn();
    expect(frame.closed).toBeNull();
    expect(questions).toHaveLength(1);
  });

  it("quien contesta a la pregunta de un cambio de página no cierra la ventana", async () => {
    drawing();
    const left = leaving.leave();
    await turn();
    frame.request(0);
    questions[0]!.answer(true);
    expect(await left).toBe(true);
    await turn();
    expect(frame.closed).toBeNull();
  });

  it("lo que se escribe mientras no se puede releer la página no se pierde al salir", async () => {
    backend.readErrors.push(error("storage"), error("storage"));
    session.edit(create(20));
    await session.settle();
    session.edit({ type: "setSourceText", region: "id-1", text: "hola" });
    const left = leaving.leave();
    await turn();
    expect(questions.map(({ title }) => title)).toEqual(["Hay un cambio sin guardar"]);
    questions[0]!.answer(false);
    expect(await left).toBe(false);
    session.reload();
    await turn();
    expect(backend.content("pagina-1").regions[0]!.sourceText).toMatchObject({ text: "hola" });
  });

  it("insistir no corta un guardado que sigue en curso", async () => {
    const release = hold();
    session.edit(create(20));
    frame.request(0);
    await turn();
    // SQLite puede esperar 5 s a otro programa.
    for (const second of [5, 6, 30]) {
      frame.request(second);
      await turn();
    }
    expect(frame.closed).toBeNull();
    release();
    await turn();
    expect(frame.closed).toBe("finished");
    expect(backend.content("pagina-1").regions).toHaveLength(1);
  });

  it("si la interfaz no contesta, insistir pasado un momento cierra", () => {
    leaving = { close: () => {} } as Leaving;
    frame.request(0);
    frame.request(4);
    expect(frame.closed).toBeNull();
    frame.request(5);
    expect(frame.closed).toBe("forced");
  });

  it("si el guardado tarda, deja cerrar sin él o seguir esperando", async () => {
    hold();
    session.edit(create(20));
    frame.request(0);
    await turn(4000);
    expect(questions).toHaveLength(0);
    await turn(1000);
    expect(questions.map(({ title }) => title)).toEqual(["Todavía se está guardando"]);
    questions.shift()!.answer(false);
    await turn(5000);
    expect(questions).toHaveLength(1);
    expect(frame.closed).toBeNull();
    questions[0]!.answer(true);
    await turn();
    expect(frame.closed).toBe("finished");
  });

  it("si termina de guardarse mientras lo pregunta, cierra sin más", async () => {
    const release = hold();
    session.edit(create(20));
    frame.request(0);
    await turn(5000);
    expect(questions).toHaveLength(1);
    release();
    await turn();
    expect(questions).toHaveLength(0);
    expect(frame.closed).toBe("finished");
  });

  it("no ofrece cerrar si solo se cambia de página", async () => {
    const release = hold();
    session.edit(create(20));
    const left = leaving.leave();
    await turn(20_000);
    expect(questions).toHaveLength(0);
    release();
    expect(await left).toBe(true);
  });

  it("si se estaba guardando para cambiar de página, cierra al terminar", async () => {
    const release = hold();
    session.edit(create(20));
    const left = leaving.leave();
    frame.request(0);
    release();
    expect(await left).toBe(false);
    expect(frame.closed).toBe("finished");
    expect(backend.content("pagina-1").regions).toHaveLength(1);
  });
});
