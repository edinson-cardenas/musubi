// Iconos propios, dibujados en una cuadrícula de 20 × 20.

const PATHS = {
  select: "M5 3.500v12l3.200-2.900 2.100 4.400 2-1-2.100-4.300 4.300-.4z",
  region: "M3.500 5.500h13v9h-13z",
  contour: "M5 6.500 11.500 4l4.500 6-4 6-7-2.500z",
  panel: "M3.500 3.500h13v13h-13zM3.500 9.500h13M10.500 9.500v7",
  pan: "M7 10V5.200a1.200 1.200 0 0 1 2.400 0V9M9.400 9V4a1.200 1.200 0 0 1 2.400 0v5M11.800 9.200V5a1.200 1.200 0 0 1 2.400 0v6.500c0 3-1.700 5-4.600 5-2.300 0-3.400-1-4.500-3l-1.700-3.100c-.7-1.300 1-2.300 1.900-1.200L7 11",
  undo: "M7.500 4 4 7.500 7.500 11M4.500 7.500H12a4 4 0 0 1 0 8H8.500",
  redo: "M12.500 4 16 7.500 12.500 11M15.500 7.500H8a4 4 0 0 0 0 8h3.500",
  folder: "M3 15.500v-11h5l1.500 2H17v9z",
  copy: "M7 7h9v10H7zM4 13V4h9",
  close: "M5 5l10 10M15 5 5 15",
  check: "M4.500 10.500 8.500 14.500 15.500 6.500",
  alert: "M10 3.500 17.500 16.500h-15zM10 8.500v3.500M10 14.200v.1",
  plus: "M10 4.500v11M4.500 10h11",
  minus: "M4.500 10h11",
  fit: "M3.500 7.500v-4h4M12.500 3.500h4v4M16.500 12.500v4h-4M7.500 16.500h-4v-4",
  remove: "M4 6h12M8 6V4h4v2M5.500 6l.7 10h7.600l.7-10M8.500 9v4.500M11.500 9v4.500",
  previous: "M12 5l-5 5 5 5",
  next: "M8 5l5 5-5 5",
  grip: "M8 5.500v.01M12 5.500v.01M8 10v.01M12 10v.01M8 14.500v.01M12 14.500v.01",
} as const;

export type IconName = keyof typeof PATHS;

export function Icon({ name }: { name: IconName }) {
  return (
    <svg className={`icon icon-${name}`} viewBox="0 0 20 20" aria-hidden="true">
      <path d={PATHS[name]} />
      {name === "contour" && (
        <path className="nodes" d="M5 6.500v.01M11.500 4v.01M16 10v.01M12 16v.01M5 13.500v.01" />
      )}
    </svg>
  );
}

/** Dos anillos enlazados: 結び, vínculo. */
export function Mark() {
  return (
    <svg className="mark" viewBox="0 0 32 20" aria-hidden="true">
      <circle cx="11" cy="10" r="7.500" />
      <circle className="second" cx="21" cy="10" r="7.500" />
      <path d="M11 2.500a7.500 7.500 0 0 1 7.500 7.500" />
    </svg>
  );
}
