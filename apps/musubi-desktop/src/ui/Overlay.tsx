// Regiones, viñetas y trazos en curso, dibujados con Konva sobre la página.
// Las coordenadas son las de la página y los trazos no cambian de grosor con
// el zoom.

import type { ReactNode } from "react";
import { Circle, Group, Layer, Line, Rect, Stage, Text } from "react-konva";
import type { Bounds, Geometry, PageView, Point, RegionView } from "../generated/types";
import { type ContourDraft, crossesItself } from "../lib/contour";
import { contourProblem, HANDLES, handlePoint } from "../lib/geometry";
import { kindInfo, ORDER_COLOR, PANEL_COLOR, PROBLEM_COLOR, PROPOSAL_COLOR, SELECTION_COLOR } from "../lib/kinds";
import type { Layers } from "../lib/layers";
import { middles } from "../lib/target";
import { type Size, toScreen, type Viewport } from "../lib/viewport";

const FONT = "'Segoe UI Variable Text', 'Segoe UI', sans-serif";

export interface OverlayProps {
  page: PageView;
  view: Viewport;
  area: Size;
  layers: Layers;
  selected: string | null;
  vertex: number | null;
  hovered: string | null;
  /** Se muestran los asideros de lo seleccionado. */
  grips: boolean;
  drawing: { bounds: Bounds; panel: boolean } | null;
  draft: ContourDraft | null;
  cursor: Point | null;
  /** El puntero está donde se cierra el contorno. */
  closing: boolean;
}

export function Overlay(props: OverlayProps) {
  const { page, view, area, layers, selected, hovered, drawing, draft } = props;
  const elements = [
    ...page.panels.map((panel, index) => ({
      ...panel,
      number: index + 1,
      color: PANEL_COLOR,
      panel: true,
      dash: false,
      outlined: layers.panels || panel.id === selected,
      numbered: layers.panels || panel.id === selected,
    })),
    ...page.regions.map((region, index) => ({
      ...region,
      number: index + 1,
      color: kindInfo(region.kind).color,
      panel: false,
      dash: region.kind === "ignore",
      outlined: layers.boxes || region.id === selected,
      numbered: layers.boxes || layers.order || region.id === selected,
    })),
  ];
  const current = elements.find(({ id }) => id === selected);
  const proposals = page.conflicts.flatMap(({ existing, proposals }) => {
    const chosen = existing.some((id) => id === selected);
    const panel = page.panels.some(({ id }) => existing.includes(id));
    if (!chosen && !(panel ? layers.panels : layers.boxes)) return [];
    return proposals.map((geometry) => ({ geometry, panel, chosen }));
  });
  return (
    <Stage width={area.width} height={area.height} listening={false} className="overlay">
      <Layer x={view.x} y={view.y} scaleX={view.scale} scaleY={view.scale}>
        {elements.filter(({ outlined }) => outlined).map(({ id, geometry, color, panel, dash }) => (
          <Outline
            key={id}
            geometry={geometry}
            color={id === selected ? outlineColor(geometry) : color}
            width={id === selected ? 2.5 : id === hovered ? 2.5 : 1.75}
            fill={id === selected ? 0.12 : panel ? 0 : id === hovered ? 0.16 : 0.08}
            dash={dash ? [5, 4] : panel ? [9, 5] : undefined}
          />
        ))}
        {proposals.map(({ geometry, chosen }, index) => (
          <Outline
            key={index}
            geometry={geometry}
            color={PROPOSAL_COLOR}
            width={chosen ? 3 : 2}
            fill={chosen ? 0.2 : 0.08}
            dash={[2, 5]}
          />
        ))}
        {layers.order && <ReadingPath regions={page.regions} />}
        {drawing && (
          <Outline
            geometry={{ bbox: drawing.bounds, contour: null }}
            color={SELECTION_COLOR}
            width={2}
            fill={0.12}
            dash={drawing.panel ? [9, 5] : undefined}
          />
        )}
      </Layer>
      <Layer>
        {elements.filter(({ numbered }) => numbered).map(({ id, geometry, number, color, panel }) => (
          <Badge
            key={id}
            at={toScreen(view, badgePoint(geometry))}
            text={String(number)}
            color={color}
            panel={panel}
            emphasis={id === selected}
          />
        ))}
        {proposals.map(({ geometry, panel }, index) => (
          <Badge
            key={index}
            at={toScreen(view, proposalPoint(geometry))}
            text="?"
            color={PROPOSAL_COLOR}
            panel={panel}
            emphasis={false}
          />
        ))}
        {current && props.grips && (
          <Grips view={view} geometry={current.geometry} vertex={props.vertex} />
        )}
        {draft && (
          <Draft view={view} draft={draft} cursor={props.cursor} closing={props.closing} />
        )}
      </Layer>
    </Stage>
  );
}

/** Une los textos en el orden en que se leen. Lo descartado no se lee. */
function ReadingPath({ regions }: { regions: readonly RegionView[] }) {
  const centers = regions
    .filter(({ kind }) => kind !== "ignore")
    .map(({ geometry: { bbox } }) => ({
      x: bbox.x + bbox.width / 2,
      y: bbox.y + bbox.height / 2,
    }));
  if (centers.length < 2) return null;
  const line = { points: flat(centers), strokeScaleEnabled: false, lineCap: "round" } as const;
  return (
    <>
      <Line {...line} stroke="#ffffffb3" strokeWidth={4} dash={[2, 7]} />
      <Line {...line} stroke={ORDER_COLOR} strokeWidth={2.25} dash={[2, 7]} />
    </>
  );
}

const outlineColor = ({ contour }: Geometry): string =>
  contour && contourProblem(contour) ? PROBLEM_COLOR : SELECTION_COLOR;

/** Alfa en hexadecimal para un color `#rrggbb`. */
const alpha = (color: string, opacity: number): string =>
  `${color}${Math.round(opacity * 255)
    .toString(16)
    .padStart(2, "0")}`;

function Outline({
  geometry: { bbox, contour },
  color,
  width,
  fill,
  dash,
}: {
  geometry: Geometry;
  color: string;
  width: number;
  fill: number;
  dash: number[] | undefined;
}) {
  const shape = (stroke: string, strokeWidth: number, more: object): ReactNode => {
    const common = { stroke, strokeWidth, strokeScaleEnabled: false, ...more };
    return contour ? (
      <Line points={flat(contour)} closed lineJoin="round" {...common} />
    ) : (
      <Rect {...bbox} {...common} />
    );
  };
  return (
    <>
      {/* El borde claro separa el trazo de un arte oscuro. */}
      {shape("#ffffffd9", width + 2.5, {})}
      {shape(color, width, { dash, ...(fill > 0 && { fill: alpha(color, fill) }) })}
    </>
  );
}

const flat = (points: readonly Point[]): number[] => points.flatMap(({ x, y }) => [x, y]);

/** El número va en la esquina, o en el punto más alto de un contorno. */
function badgePoint({ bbox, contour }: Geometry): Point {
  if (!contour) return bbox;
  return contour.reduce((best, point) => (point.y < best.y ? point : best));
}

/** El de una propuesta va al otro lado, porque puede empezar donde lo que ya estaba. */
const proposalPoint = ({ bbox }: Geometry): Point => ({ x: bbox.x + bbox.width, y: bbox.y });

function Badge({
  at,
  text,
  color,
  panel,
  emphasis,
}: {
  at: Point;
  text: string;
  color: string;
  panel: boolean;
  emphasis: boolean;
}) {
  const height = 20;
  const width = Math.max(height, 12 + 7 * text.length);
  // El de una región va encima, para no tapar sus asideros. El de una viñeta,
  // dentro, porque las viñetas se tocan.
  const offset = panel ? { x: 7, y: 7 } : { x: -5, y: -height - 7 };
  return (
    <Group x={Math.round(at.x + offset.x)} y={Math.round(at.y + offset.y)}>
      <Rect
        width={width}
        height={height}
        cornerRadius={panel ? 3 : height / 2}
        fill={emphasis ? SELECTION_COLOR : panel ? "#ffffff" : color}
        stroke={panel && !emphasis ? color : "#ffffff"}
        strokeWidth={1.5}
      />
      <Text
        width={width}
        height={height + 1}
        text={text}
        align="center"
        verticalAlign="middle"
        fontFamily={FONT}
        fontStyle="600"
        fontSize={12}
        fill={panel && !emphasis ? color : "#ffffff"}
      />
    </Group>
  );
}

function Grips({
  view,
  geometry: { bbox, contour },
  vertex,
}: {
  view: Viewport;
  geometry: Geometry;
  vertex: number | null;
}) {
  if (!contour) {
    return HANDLES.map((handle) => {
      const { x, y } = toScreen(view, handlePoint(bbox, handle));
      return (
        <Rect
          key={handle}
          x={x - 4.5}
          y={y - 4.5}
          width={9}
          height={9}
          cornerRadius={1.5}
          fill="#ffffff"
          stroke={SELECTION_COLOR}
          strokeWidth={1.75}
        />
      );
    });
  }
  return (
    <>
      {middles(view, contour).map(({ index, point }) => {
        const { x, y } = toScreen(view, point);
        return (
          <Circle
            key={`side-${index}`}
            x={x}
            y={y}
            radius={3}
            fill={SELECTION_COLOR}
            stroke="#ffffff"
            strokeWidth={1.25}
            opacity={0.75}
          />
        );
      })}
      {contour.map((point, index) => (
        <Vertex key={index} at={toScreen(view, point)} filled={index === vertex} />
      ))}
    </>
  );
}

function Vertex({ at, filled, color = SELECTION_COLOR, radius = 5 }: {
  at: Point;
  filled: boolean;
  color?: string;
  radius?: number;
}) {
  return (
    <Circle
      x={at.x}
      y={at.y}
      radius={radius}
      fill={filled ? color : "#ffffff"}
      stroke={filled ? "#ffffff" : color}
      strokeWidth={1.75}
    />
  );
}

function Draft({
  view,
  draft: { points },
  cursor,
  closing,
}: {
  view: Viewport;
  draft: ContourDraft;
  cursor: Point | null;
  closing: boolean;
}) {
  const open = cursor && !closing ? [...points, cursor] : points;
  const color = crossesItself(open) ? PROBLEM_COLOR : SELECTION_COLOR;
  const line = flat(open.map((point) => toScreen(view, point)));
  return (
    <>
      <Line points={line} closed={closing} stroke="#ffffffd9" strokeWidth={4.5} lineJoin="round" />
      <Line
        points={line}
        closed={closing}
        stroke={color}
        strokeWidth={2}
        lineJoin="round"
        {...(closing && { fill: alpha(color, 0.16) })}
      />
      {points.map((point, index) => {
        const first = index === 0 && points.length >= 3;
        return (
          <Vertex
            key={index}
            at={toScreen(view, point)}
            filled={first && closing}
            color={color}
            radius={first ? 7 : 4}
          />
        );
      })}
    </>
  );
}
