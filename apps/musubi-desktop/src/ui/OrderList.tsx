import { type ReactNode, useEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { dropIndex, move } from "../lib/reorder";
import { Icon } from "./Icon";

export interface Row {
  id: string;
  /** Clave que no cambia al guardar un elemento nuevo. */
  key: string;
  /** Nombre para lectores de pantalla. */
  name: string;
  color: string;
  /** Espera una decisión. */
  disputed: boolean;
  content: ReactNode;
}

interface Drag {
  from: number;
  to: number;
  offset: number;
  start: number;
  middles: number[];
  height: number;
}

/** Lista numerada que se ordena arrastrando o con las flechas. */
export function OrderList({
  rows,
  selected,
  square,
  onSelect,
  onOrder,
  onAnnounce,
}: {
  rows: Row[];
  selected: string | null;
  square?: boolean;
  onSelect: (id: string) => void;
  onOrder: (ids: string[]) => void;
  onAnnounce: (message: string) => void;
}) {
  const list = useRef<HTMLOListElement>(null);
  const [drag, setDrag] = useState<Drag | null>(null);

  useEffect(() => {
    const row = list.current?.querySelector("[data-selected]");
    // En una ventana baja la lista no tiene su propio desplazamiento, y moverla
    // escondería las propiedades de lo elegido.
    const area = list.current?.parentElement;
    if (area && getComputedStyle(area).overflowY === "auto") {
      row?.scrollIntoView({ block: "nearest" });
    }
  }, [selected]);

  const reorder = (from: number, to: number) => {
    const row = rows[from];
    if (!row || from === to || to < 0 || to >= rows.length) return;
    const ids = rows.map(({ id }) => id);
    onOrder(move(ids, from, to));
    onAnnounce(`${row.name}, ahora en la posición ${to + 1} de ${rows.length}`);
  };

  /** Desplazamiento de una fila mientras se arrastra otra. */
  const shift = (index: number): number => {
    if (!drag) return 0;
    if (index === drag.from) return drag.offset;
    if (index > drag.from && index <= drag.to) return -drag.height;
    if (index < drag.from && index >= drag.to) return drag.height;
    return 0;
  };

  return (
    <ol ref={list} className={`order${drag ? " dragging" : ""}${square ? " square" : ""}`}>
      {rows.map((row, index) => (
        <li
          key={row.key}
          data-selected={row.id === selected || undefined}
          data-dragged={drag?.from === index || undefined}
          style={{ transform: drag ? `translateY(${shift(index)}px)` : undefined }}
        >
          <button
            type="button"
            className="grip"
            title="Arrastra para cambiar el orden, o usa las flechas ↑ y ↓"
            aria-label={`Mover ${row.name}, posición ${index + 1} de ${rows.length}. Usa las flechas arriba y abajo.`}
            onKeyDown={(event) => {
              const step = { ArrowUp: -1, ArrowDown: 1 }[event.key];
              if (step) {
                event.preventDefault();
                reorder(index, index + step);
              }
            }}
            onPointerDown={(event) => {
              const items = [...(list.current?.children ?? [])];
              const boxes = items.map((item) => item.getBoundingClientRect());
              if (event.button !== 0 || boxes.length < 2) return;
              event.currentTarget.setPointerCapture(event.pointerId);
              setDrag({
                from: index,
                to: index,
                offset: 0,
                start: event.clientY,
                middles: boxes.map((box) => box.top + box.height / 2),
                height: boxes[index]!.height,
              });
            }}
            onPointerMove={(event) => {
              if (!drag) return;
              const offset = event.clientY - drag.start;
              const middle = drag.middles[drag.from]! + offset;
              const to = dropIndex(drag.middles, drag.from, middle);
              // Al soltar cuenta el último movimiento, así que se aplica ya.
              flushSync(() => setDrag({ ...drag, offset, to }));
            }}
            onPointerUp={() => {
              if (drag) reorder(drag.from, drag.to);
              setDrag(null);
            }}
            onPointerCancel={() => setDrag(null)}
          >
            <Icon name="grip" />
          </button>
          <button
            type="button"
            className="row"
            aria-pressed={row.id === selected}
            onClick={() => onSelect(row.id)}
          >
            <span className="badge" style={{ background: row.color }}>
              {index + 1}
            </span>
            {row.content}
            {row.disputed && (
              <>
                <Icon name="alert" />
                <span className="hidden">, por decidir</span>
              </>
            )}
          </button>
        </li>
      ))}
    </ol>
  );
}
