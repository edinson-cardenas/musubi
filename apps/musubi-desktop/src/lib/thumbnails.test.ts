import { expect, it } from "vitest";
import { Thumbnails } from "./thumbnails";

/** Miniaturas que se terminan a mano, para ver cuántas hay a la vez. */
function setup() {
  const started: string[] = [];
  const closed: string[] = [];
  const pending: { done: () => void; fail: () => void }[] = [];
  const thumbnails = new Thumbnails((image) => {
    started.push(image);
    return new Promise((resolve, reject) => {
      pending.push({
        done: () => {
          const close = () => closed.push(image);
          resolve({ image, close } as unknown as ImageBitmap);
        },
        fail: () => reject(new Error("dañada")),
      });
    });
  });
  const shown: string[] = [];
  const request = (image: string) =>
    thumbnails.request(image, (made) => shown.push((made as unknown as { image: string }).image));
  const finish = async (how: "done" | "fail" = "done") => {
    pending.shift()![how]();
    await new Promise((resolve) => setTimeout(resolve));
  };
  return { started, shown, closed, request, finish };
}

it("reduce las páginas de una en una y libera cada una al entregarla", async () => {
  const { started, shown, closed, request, finish } = setup();
  request("1");
  request("2");
  expect(started).toEqual(["1"]);
  await finish();
  expect(started).toEqual(["1", "2"]);
  await finish();
  expect(shown).toEqual(["1", "2"]);
  expect(closed).toEqual(["1", "2"]);
});

it("salta las que ya no se ven", async () => {
  const { started, shown, request, finish } = setup();
  request("1");
  const leave = request("2");
  request("3");
  leave();
  await finish();
  expect(started).toEqual(["1", "3"]);
  await finish();
  expect(shown).toEqual(["1", "3"]);
});

it("la que deja de verse mientras se hace se libera y se puede volver a pedir", async () => {
  const { shown, closed, request, finish } = setup();
  request("1")();
  await finish();
  expect(shown).toEqual([]);
  expect(closed).toEqual(["1"]);
  request("1");
  await finish();
  expect(shown).toEqual(["1"]);
});

it("una página dañada no detiene a las demás y se puede volver a pedir", async () => {
  const { started, shown, request, finish } = setup();
  request("1");
  request("2");
  await finish("fail");
  await finish();
  expect(shown).toEqual(["2"]);
  request("1");
  await finish();
  expect(started).toEqual(["1", "2", "1"]);
  expect(shown).toEqual(["2", "1"]);
});
