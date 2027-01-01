import {
  type PointerEvent as ReactPointerEvent,
  type Ref,
  useEffect,
  useImperativeHandle,
  useRef,
  useState,
} from "react";
import { flushSync } from "react-dom";
import type { CommandError, Geometry, PageView, Point, Shape } from "../generated/types";
import {
  closesAt,
  type ContourDraft,
  insertVertex,
  moveVertex,
} from "../lib/contour";
import {
  boundsBetween,
  boxShape,
  contourShape,
  geometryOf,
  type Handle,
  MIN_SIDE,
  resize,
  shapeOf,
  snap,
  translate,
} from "../lib/geometry";
import { type Layers, visible } from "../lib/layers";
import type { Tool } from "../lib/shortcuts";
import { gripAt, type Item, itemAt, REACH, type Target } from "../lib/target";
import { pan, type Size, toPage, type Viewport, zoomTo } from "../lib/viewport";
import { Overlay } from "./Overlay";
import { PageImage } from "./PageImage";

/** Lo que recorre el puntero antes de contar como arrastre, en píxeles de CSS. */
const SLACK = 3;

/** Arrastre en curso. Nada se guarda hasta soltar. */
type Gesture =
  | { type: "pan"; last: Point }
  | { type: "draw"; from: Point; to: Point }
  | {
      type: "edit";
      id: string;
      start: Point;
      moved: boolean;
      /** Forma que corresponde a un punto de la página. */
      apply: (point: Point) => Geometry;
      geometry: Geometry;
      /** Vértice que se está moviendo. */
      vertex: number | null;
    };

export interface CanvasHandle {
  focus(): void;
  /** Abandona el arrastre en curso. `false` si no había. */
  cancel(): boolean;
}

export interface CanvasProps {
  page: PageView;
  view: Viewport;
  area: Size;
  /** Píxeles de pantalla por píxel de CSS. */
  ratio: number;
  tool: Tool;
  /** La página está cambiando y no se puede empezar nada en ella. */
  locked: boolean;
  selected: string | null;
  vertex: number | null;
  draft: ContourDraft | null;
  layers: Layers;
  /** ID actual de un elemento que se empezó a arrastrar con el provisional. */
  currentId: (id: string) => string;
  explainImage: () => Promise<CommandError | null>;
  onArea: (area: Size) => void;
  onView: (view: Viewport) => void;
  onSelect: (id: string | null) => void;
  onVertex: (index: number | null) => void;
  onDraw: (shape: Shape) => void;
  onShape: (id: string, shape: Shape) => void;
  onRemoveVertex: (index: number) => void;
  onPoint: (point: Point) => void;
  onCloseDraft: () => void;
  ref: Ref<CanvasHandle>;
}

export function Canvas(props: CanvasProps) {
  const { page, view, area, ratio, tool, selected, draft, layers, ref } = props;
  const container = useRef<HTMLDivElement>(null);
  const [gesture, setGesture] = useState<Gesture | null>(null);
  const [hover, setHover] = useState<Target | null>(null);
  const [cursor, setCursor] = useState<Point | null>(null);

  useImperativeHandle(
    ref,
    () => ({
      focus: () => container.current?.focus({ preventScroll: true }),
      cancel: () => {
        setGesture(null);
        return gesture !== null;
      },
    }),
    [gesture],
  );

  const { onArea } = props;
  useEffect(() => {
    const element = container.current;
    if (!element) return;
    const observer = new ResizeObserver(() =>
      onArea({ width: element.clientWidth, height: element.clientHeight }),
    );
    // Medido en píxeles de pantalla, también avisa cuando cambia su densidad.
    observer.observe(element, { box: "device-pixel-content-box" });
    return () => observer.disconnect();
  }, [onArea]);

  // React registra la rueda como pasiva y no dejaría evitar el desplazamiento.
  const wheel = useRef((_: WheelEvent) => {});
  useEffect(() => {
    wheel.current = (event) => {
      event.preventDefault();
      if (gesture && gesture.type !== "pan") return;
      if (event.ctrlKey) {
        // Un gesto del panel táctil llega como muchos pasos pequeños.
        const speed = Math.abs(event.deltaY) < 50 ? 0.01 : 0.002;
        const scale = view.scale * Math.exp(-event.deltaY * speed);
        props.onView(zoomTo(view, scale, pointer(event), page, area, ratio));
      } else {
        const sideways = event.shiftKey && event.deltaX === 0;
        const [dx, dy] = sideways ? [event.deltaY, 0] : [event.deltaX, event.deltaY];
        props.onView(pan(view, -dx, -dy, page, area));
      }
    };
  });
  useEffect(() => {
    const element = container.current;
    // Cada paso parte del zoom que dejó el anterior.
    const listener = (event: WheelEvent) => flushSync(() => wheel.current(event));
    element?.addEventListener("wheel", listener, { passive: false });
    return () => element?.removeEventListener("wheel", listener);
  }, []);

  /** Posición del puntero en el lienzo, en píxeles de CSS. */
  const pointer = (event: { clientX: number; clientY: number }): Point => {
    const box = container.current?.getBoundingClientRect();
    return { x: event.clientX - (box?.left ?? 0), y: event.clientY - (box?.top ?? 0) };
  };

  const items: Item[] = [...page.regions, ...page.panels];
  const current = items.find((item) => item.id === selected) ?? null;

  /** Lo que se puede tocar con la herramienta elegida. */
  const targetAt = (at: Point): Target | null => {
    if (tool === "pan" || tool === "contour") return null;
    const grip = current && gripAt(view, at, current);
    if (grip || tool !== "select") return grip;
    // Lo que no se ve no se puede elegir.
    return itemAt(
      view,
      at,
      visible(page.regions, layers.boxes, selected),
      visible(page.panels, layers.panels, selected),
    );
  };

  const beginEdit = (target: Target, at: Point): Gesture | null => {
    const start = toPage(view, at);
    const edit = (
      item: Item,
      apply: (point: Point) => Geometry,
      vertex: number | null = null,
    ): Gesture => ({
      type: "edit",
      id: item.id,
      start: at,
      moved: false,
      apply,
      geometry: item.geometry,
      vertex,
    });
    if (target.type === "item") {
      const item = items.find(({ id }) => id === target.id);
      // Una viñeta ocupa media página: solo se mueve si ya estaba elegida.
      const isPanel = page.panels.some(({ id }) => id === target.id);
      if (!item || (isPanel && item.id !== selected)) return null;
      return edit(item, (point) =>
        translate(item.geometry, point.x - start.x, point.y - start.y, page),
      );
    }
    if (!current) return null;
    const { bbox, contour } = current.geometry;
    if (target.type === "handle") {
      const { handle } = target;
      return edit(current, (point) => ({ bbox: resize(bbox, handle, point, page), contour: null }));
    }
    if (!contour) return null;
    const moved = (points: readonly Point[], index: number) => (point: Point) =>
      geometryOf(contourShape(moveVertex(points, index, snap(point, page))));
    if (target.type === "vertex") {
      return edit(current, moved(contour, target.index), target.index);
    }
    const added = insertVertex(contour, target.index, snap(start, page));
    return edit(current, moved(added, target.index + 1), target.index + 1);
  };

  const onPointerDown = (event: ReactPointerEvent) => {
    if (event.button > 1 || gesture) return;
    // Quien usa el ratón ya sabe dónde está: el borde de foco es para el teclado.
    event.currentTarget.toggleAttribute("data-pointer", true);
    container.current?.focus({ preventScroll: true });
    event.preventDefault();
    const at = pointer(event);
    if (event.button === 1 || tool === "pan") {
      event.currentTarget.setPointerCapture(event.pointerId);
      setGesture({ type: "pan", last: at });
      return;
    }
    if (tool === "contour") {
      const point = toPage(view, at);
      if (draft && closesAt(draft, point, REACH / view.scale)) props.onCloseDraft();
      else props.onPoint(snap(point, page));
      return;
    }
    const target = targetAt(at);
    event.currentTarget.setPointerCapture(event.pointerId);
    if (target) {
      const next = beginEdit(target, at);
      if (target.type === "item") props.onSelect(target.id);
      props.onVertex(target.type === "vertex" ? target.index : null);
      setGesture(next);
    } else if (tool === "select") {
      props.onSelect(null);
    } else {
      const from = snap(toPage(view, at), page);
      setGesture({ type: "draw", from, to: from });
    }
  };

  /** Sigue el puntero. React dibuja ya, para que al soltar no falte el último tramo. */
  const onPointerMove = (event: ReactPointerEvent) => flushSync(() => follow(event));

  const follow = (event: ReactPointerEvent) => {
    const at = pointer(event);
    if (!gesture) {
      setHover(targetAt(at));
      setCursor(tool === "contour" ? toPage(view, at) : null);
      return;
    }
    if (gesture.type === "pan") {
      props.onView(pan(view, at.x - gesture.last.x, at.y - gesture.last.y, page, area));
      setGesture({ type: "pan", last: at });
    } else if (gesture.type === "draw") {
      setGesture({ ...gesture, to: snap(toPage(view, at), page) });
    } else {
      const { start } = gesture;
      const moved = gesture.moved || Math.hypot(at.x - start.x, at.y - start.y) >= SLACK;
      if (moved) setGesture({ ...gesture, moved, geometry: gesture.apply(toPage(view, at)) });
    }
  };

  const onPointerUp = () => {
    if (!gesture) return;
    if (gesture.type === "draw") {
      const bounds = boundsBetween(gesture.from, gesture.to);
      const least = Math.max(MIN_SIDE, SLACK / view.scale);
      if (Math.min(bounds.width, bounds.height) >= least) props.onDraw(boxShape(bounds));
    } else if (gesture.type === "edit" && gesture.moved) {
      props.onShape(gesture.id, shapeOf(gesture.geometry));
      if (gesture.vertex !== null) props.onVertex(gesture.vertex);
    }
    setGesture(null);
  };

  const editing = gesture?.type === "edit" && gesture.moved ? gesture : null;
  const shown = editing
    ? {
        ...page,
        regions: replace(page.regions, props.currentId(editing.id), editing.geometry),
        panels: replace(page.panels, props.currentId(editing.id), editing.geometry),
      }
    : page;
  const closing = !!draft && !!cursor && closesAt(draft, cursor, REACH / view.scale);

  return (
    <div
      ref={container}
      className="canvas"
      inert={props.locked}
      tabIndex={0}
      role="application"
      aria-label={`Página ${page.number}. Las listas de la derecha recorren sus regiones y viñetas.`}
      style={{ cursor: cursorFor(tool, gesture, hover, closing) }}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onBlur={(event) => event.currentTarget.toggleAttribute("data-pointer", false)}
      onPointerCancel={() => setGesture(null)}
      onPointerLeave={() => {
        setHover(null);
        setCursor(null);
      }}
      onDoubleClick={(event) => {
        const target = targetAt(pointer(event));
        if (target?.type === "vertex") props.onRemoveVertex(target.index);
      }}
    >
      <PageImage
        key={page.image}
        page={page}
        view={view}
        ratio={ratio}
        explain={props.explainImage}
      />
      <Overlay
        // Al pasar a otra pantalla cambia la densidad de los lienzos.
        key={ratio}
        page={shown}
        view={view}
        area={area}
        layers={layers}
        selected={selected}
        vertex={editing ? editing.vertex : props.vertex}
        hovered={!gesture && hover?.type === "item" ? hover.id : null}
        grips={tool !== "contour" && tool !== "pan"}
        drawing={
          gesture?.type === "draw"
            ? { bounds: boundsBetween(gesture.from, gesture.to), panel: tool === "panel" }
            : null
        }
        draft={draft}
        cursor={cursor && snap(cursor, page)}
        closing={closing}
      />
    </div>
  );
}

function replace<T extends Item>(items: T[], id: string, geometry: Geometry): T[] {
  return items.map((item) => (item.id === id ? { ...item, geometry } : item));
}

const RESIZE: Record<Handle, string> = {
  nw: "nwse-resize",
  se: "nwse-resize",
  ne: "nesw-resize",
  sw: "nesw-resize",
  n: "ns-resize",
  s: "ns-resize",
  e: "ew-resize",
  w: "ew-resize",
};

function cursorFor(
  tool: Tool,
  gesture: Gesture | null,
  hover: Target | null,
  closing: boolean,
): string {
  if (gesture?.type === "pan") return "grabbing";
  if (tool === "pan") return "grab";
  if (closing) return "pointer";
  if (hover?.type === "handle") return RESIZE[hover.handle];
  if (hover?.type === "side") return "copy";
  if (hover) return hover.type === "vertex" ? "move" : "pointer";
  return tool === "select" ? "default" : "crosshair";
}

