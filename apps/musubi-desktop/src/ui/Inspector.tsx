import { type ReactNode, type Ref, useEffect, useRef } from "react";
import type {
  Geometry,
  PageView,
  RegionKind,
  RegionView,
  Resolution,
  Shape,
} from "../generated/types";
import { conflictOf, type Dispute, explain } from "../lib/conflicts";
import { boxShape, MIN_SIDE, shapeOf, translate } from "../lib/geometry";
import { kindInfo, PANEL_COLOR } from "../lib/kinds";
import { KindPicker, NumberField, TextField, type TextFieldHandle } from "./Fields";
import { Icon } from "./Icon";
import { OrderList } from "./OrderList";

export interface InspectorProps {
  page: PageView;
  /** La página está cambiando y no se puede empezar nada en ella. */
  locked: boolean;
  selected: string | null;
  language: string;
  newKind: RegionKind;
  textField: Ref<TextFieldHandle>;
  stableKey: (id: string) => string;
  onSelect: (id: string) => void;
  onNewKind: (kind: RegionKind) => void;
  onKind: (region: string, kind: RegionKind) => void;
  onText: (region: string, text: string | null) => void;
  onShape: (id: string, shape: Shape) => void;
  onRemove: (id: string) => void;
  /** Decide el conflicto al que pertenece un elemento. */
  onResolve: (id: string, resolution: Resolution) => void;
  onOrderRegions: (ids: string[]) => void;
  onOrderPanels: (ids: string[]) => void;
  onCopyImagePath: () => void;
  onAnnounce: (message: string) => void;
}

export function Inspector(props: InspectorProps) {
  const { page, selected, stableKey, onSelect, onAnnounce } = props;
  const region = page.regions.findIndex(({ id }) => id === selected);
  const panel = page.panels.findIndex(({ id }) => id === selected);
  const aside = useRef<HTMLElement>(null);
  useEffect(() => {
    // Al elegir en el lienzo, sus propiedades quedan a la vista.
    const element = aside.current;
    if (element && !element.contains(document.activeElement)) element.scrollTop = 0;
  }, [selected]);
  return (
    <aside ref={aside} className="inspector" inert={props.locked} aria-label="Propiedades">
      <div className="lists">
        <Undecided page={page} selected={selected} onSelect={onSelect} />
        <h2>
          Orden de lectura <span className="count">{page.regions.length}</span>
        </h2>
        {page.regions.length > 0 ? (
          <OrderList
            selected={selected}
            onSelect={onSelect}
            onOrder={props.onOrderRegions}
            onAnnounce={onAnnounce}
            rows={page.regions.map((item, index) => ({
              id: item.id,
              key: stableKey(item.id),
              name: `Región ${index + 1}`,
              color: kindInfo(item.kind).color,
              disputed: conflictOf(page, item.id) !== null,
              content: <RegionSummary region={item} language={props.language} />,
            }))}
          />
        ) : (
          <p className="empty">
            Elige <b>Región</b> (M) y arrastra sobre un texto, o <b>Contorno</b> (P) para seguir su
            forma.
          </p>
        )}
        <h2>
          Viñetas <span className="count">{page.panels.length}</span>
        </h2>
        {page.panels.length > 0 ? (
          <OrderList
            square
            selected={selected}
            onSelect={onSelect}
            onOrder={props.onOrderPanels}
            onAnnounce={onAnnounce}
            rows={page.panels.map((item, index) => ({
              id: item.id,
              key: stableKey(item.id),
              name: `Viñeta ${index + 1}`,
              color: PANEL_COLOR,
              disputed: conflictOf(page, item.id) !== null,
              content: (
                <span className="summary quiet">
                  {Math.round(item.geometry.bbox.width)} × {Math.round(item.geometry.bbox.height)}
                </span>
              ),
            }))}
          />
        ) : (
          <p className="empty">
            Elige <b>Viñeta</b> (K) y arrastra de una esquina a otra.
          </p>
        )}
      </div>
      {region >= 0 ? (
        <RegionProperties
          // Lo que se está escribiendo en un campo es de este elemento.
          key={stableKey(page.regions[region]!.id)}
          {...props}
          region={page.regions[region]!}
          position={region + 1}
        />
      ) : panel >= 0 ? (
        <Properties
          key={stableKey(page.panels[panel]!.id)}
          {...props}
          id={page.panels[panel]!.id}
          title={`Viñeta ${panel + 1}`}
          geometry={page.panels[panel]!.geometry}
        />
      ) : (
        <section className="properties">
          <header>
            <h2>Regiones nuevas</h2>
          </header>
          <div className="field">
            <span className="label">Tipo</span>
            <KindPicker value={props.newKind} onChange={props.onNewKind} />
          </div>
        </section>
      )}
      <footer className="page-meta">
        <div className="page-id">
          <span className="label">ID de la página</span>
          <code title={page.id}>{page.id}</code>
        </div>
        <button
          type="button"
          className="tool"
          title="Copiar ruta de la imagen, para preparar sus máscaras en otro programa"
          onClick={props.onCopyImagePath}
        >
          <Icon name="copy" />
          <span className="hidden">Copiar ruta de la imagen</span>
        </button>
      </footer>
    </aside>
  );
}

/** Los conflictos de la página. Al elegir uno se ve qué se puede hacer. */
function Undecided({
  page,
  selected,
  onSelect,
}: Pick<InspectorProps, "page" | "selected" | "onSelect">) {
  if (page.conflicts.length === 0) return null;
  return (
    <section className="undecided-list" aria-labelledby="por-decidir">
      <h2 id="por-decidir">
        <Icon name="alert" />
        Por decidir <span className="count">{page.conflicts.length}</span>
      </h2>
      <ul>
        {page.conflicts.map((conflict) => {
          const { name, finding } = explain(page, conflict);
          const [first] = conflict.existing;
          return (
            <li key={first}>
              <button
                type="button"
                aria-pressed={conflict.existing.some((id) => id === selected)}
                onClick={() => onSelect(first!)}
              >
                <strong>{name}</strong> <span>{finding}</span>
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

function Decision({
  dispute: { explanation, consequence, keep, accept },
  onResolve,
}: {
  dispute: Dispute;
  onResolve: (resolution: Resolution) => void;
}) {
  return (
    <div className="decision" role="group" aria-label="Por decidir">
      <p>
        <strong>{explanation}</strong>
      </p>
      <div className="choices">
        <button type="button" className="button" onClick={() => onResolve("keep")}>
          {keep}
        </button>
        <button type="button" className="button" onClick={() => onResolve("accept")}>
          {accept}
        </button>
      </div>
      <p>{consequence}</p>
    </div>
  );
}

function RegionSummary({ region, language }: { region: RegionView; language: string }) {
  const { sourceText, kind } = region;
  if (sourceText.state === "set") {
    return (
      <span className="summary" lang={language}>
        {sourceText.text}
      </span>
    );
  }
  return (
    <span className="summary quiet">
      {kindInfo(kind).label} · {sourceText.state === "cleared" ? "sin texto" : "falta el texto"}
    </span>
  );
}

function RegionProperties(props: InspectorProps & { region: RegionView; position: number }) {
  const { region, position } = props;
  return (
    <Properties
      {...props}
      id={region.id}
      title={`Región ${position}`}
      geometry={region.geometry}
      actions={
        region.geometry.contour && (
          <button
            type="button"
            className="link"
            onClick={() => props.onShape(region.id, boxShape(region.geometry.bbox))}
          >
            Quitar contorno
          </button>
        )
      }
    >
      <div className="field">
        <span className="label">Tipo</span>
        <KindPicker value={region.kind} onChange={(kind) => props.onKind(region.id, kind)} />
      </div>
      <TextField
        ref={props.textField}
        value={region.sourceText}
        language={props.language}
        onSave={(text) => props.onText(region.id, text)}
      />
    </Properties>
  );
}

function Properties({
  id,
  title,
  geometry,
  actions,
  children,
  page,
  onShape,
  onRemove,
  onResolve,
}: InspectorProps & {
  id: string;
  title: string;
  geometry: Geometry;
  actions?: ReactNode;
  children?: ReactNode;
}) {
  const { bbox, contour } = geometry;
  const conflict = conflictOf(page, id);
  const shift = (dx: number, dy: number) => onShape(id, shapeOf(translate(geometry, dx, dy, page)));
  const measure = (change: Partial<typeof bbox>) => onShape(id, boxShape({ ...bbox, ...change }));
  return (
    <section className="properties">
      <header>
        <h2>{title}</h2>
        <button
          type="button"
          className="tool small"
          title={`Quitar ${title.toLowerCase()} (Supr)`}
          aria-label={`Quitar ${title.toLowerCase()}`}
          aria-keyshortcuts="Delete"
          onClick={() => onRemove(id)}
        >
          <Icon name="remove" />
        </button>
      </header>
      {conflict && (
        <Decision
          dispute={explain(page, conflict)}
          onResolve={(resolution) => onResolve(id, resolution)}
        />
      )}
      {children}
      <div className="field">
        <div className="label">
          {contour ? `Contorno de ${contour.length} puntos` : "Caja, en píxeles"}
          {actions}
        </div>
        <div className="measures">
          <NumberField
            label="X"
            name="Distancia al borde izquierdo"
            value={bbox.x}
            min={0}
            max={Math.floor(page.width - bbox.width)}
            onChange={(x) => shift(x - bbox.x, 0)}
          />
          <NumberField
            label="Y"
            name="Distancia al borde superior"
            value={bbox.y}
            min={0}
            max={Math.floor(page.height - bbox.height)}
            onChange={(y) => shift(0, y - bbox.y)}
          />
          {!contour && (
            <>
              <NumberField
                label="An"
                name="Ancho"
                value={bbox.width}
                min={MIN_SIDE}
                max={Math.floor(page.width - bbox.x)}
                onChange={(width) => measure({ width })}
              />
              <NumberField
                label="Al"
                name="Alto"
                value={bbox.height}
                min={MIN_SIDE}
                max={Math.floor(page.height - bbox.y)}
                onChange={(height) => measure({ height })}
              />
            </>
          )}
        </div>
      </div>
    </section>
  );
}
