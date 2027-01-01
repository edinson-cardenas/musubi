// Generado desde Rust con `npm run generate:types`. No se edita a mano.

export type ProjectView = { 
/**
 * Nombre de su carpeta, sin la extensión.
 */
name: string, 
/**
 * Etiqueta del idioma de origen, por ejemplo `ja`.
 */
sourceLanguage: string, 
/**
 * En orden, también las que faltan por importar.
 */
pages: Array<PageItem>, 
/**
 * Está en una carpeta de OneDrive, que puede dañar su base.
 */
synced: boolean, };

export type PageItem = { id: string, number: number, regions: number, panels: number, 
/**
 * Conflictos que esperan una decisión.
 */
conflicts: number, 
/**
 * Dirección de su imagen, para la miniatura. `null` si no está disponible.
 */
image: string | null, 
/**
 * Tamaño de su imagen. `null` si no está disponible.
 */
size: PageSize | null, 
/**
 * Qué cambió al importarla y conviene comprobar.
 */
notice: string | null, 
/**
 * Por qué no se puede abrir. `null` si está disponible.
 */
unavailable: Unavailable | null, };

export type PageSize = { width: number, height: number, };

export type Unavailable = { reason: string, recovery: Recovery, };

export type Recovery = "replace" | "repeat";

export type PageView = { id: string, number: number, 
/**
 * Tamaño de la imagen de trabajo, en píxeles.
 */
width: number, height: number, 
/**
 * Dirección de la imagen original en el protocolo de la aplicación.
 */
image: string, 
/**
 * En orden de lectura.
 */
regions: Array<RegionView>, panels: Array<PanelView>, 
/**
 * En el orden de lectura de lo que ya estaba.
 */
conflicts: Array<ConflictView>, revisions: SeenRevisions, history: HistoryView, };

export type SeenRevisions = { chapter: string, 
/**
 * De la página y de las que comparten alguna nota con ella, por su ID.
 */
pages: Record<string, string>, };

export type RegionView = { id: string, kind: RegionKind, geometry: Geometry, sourceText: SourceText, };

export type PanelView = { id: string, geometry: Geometry, };

export type ConflictView = { 
/**
 * Regiones, o viñetas, que ya estaban, en orden de lectura.
 */
existing: Array<string>, 
/**
 * Lo que propone el detector. Vacío si no encuentra lo que ya estaba.
 */
proposals: Array<Geometry>, };

export type SourceText = { "state": "unset" } | { "state": "set", text: string, } | { "state": "cleared" };

export type Geometry = { bbox: Bounds, contour: Array<Point> | null, };

export type Bounds = { x: number, y: number, width: number, height: number, };

export type Point = { x: number, y: number, };

export type RegionKind = "dialogueBubble" | "thoughtBubble" | "narrationBox" | "sfxFloating" | "backgroundText" | "ignore";

export type HistoryView = { undo: HistoryStep | null, redo: HistoryStep | null, };

export type HistoryStep = { target: string, 
/**
 * Revisiones de lo que cambió, en una forma que solo interpreta Rust.
 */
seen: string, 
/**
 * Qué hizo, para mostrarlo: «cambiar el tipo».
 */
label: string, };

export type EditRequest = { page: string, seen: SeenRevisions, edit: PageEdit, };

export type PageEdit = { "type": "createRegion", kind: RegionKind, shape: Shape, } | { "type": "setRegionShape", region: string, shape: Shape, } | { "type": "setRegionKind", region: string, kind: RegionKind, } | { "type": "setSourceText", region: string, text: string | null, } | { "type": "orderRegions", regions: Array<string>, } | { "type": "archiveRegion", region: string, } | { "type": "createPanel", shape: Shape, } | { "type": "setPanelShape", panel: string, shape: Shape, } | { "type": "orderPanels", panels: Array<string>, } | { "type": "archivePanel", panel: string, } | { "type": "resolveRegionConflict", region: string, resolution: Resolution, } | { "type": "resolvePanelConflict", panel: string, resolution: Resolution, };

export type Resolution = "keep" | "accept";

export type Shape = { "type": "box", bbox: Bounds, } | { "type": "contour", points: Array<Point>, };

export type EditResult = { 
/**
 * Página que cambió. Deshacer puede cambiar una distinta de la que se ve.
 */
pageId: string, 
/**
 * La página leída después de guardar. `null` si no se pudo leer: el
 * cambio está guardado, así que hay que leerla y no repetirlo.
 */
page: PageView | null, 
/**
 * Región o viñeta que creó o recuperó.
 */
created: string | null, };

export type CommandError = { code: ErrorCode, message: string, 
/**
 * Qué puede hacer el usuario, si se sabe.
 */
hint: string | null, };

export type ErrorCode = "noProject" | "open" | "stale" | "missing" | "rejected" | "busy" | "import" | "unopened" | "model" | "install" | "storage" | "internal";

export type HomeView = { 
/**
 * Versión de Musubi, según SemVer.
 */
version: string, 
/**
 * Del último que se abrió al más antiguo.
 */
recents: Array<RecentProject>, };

export type RecentProject = { id: number, 
/**
 * Nombre de su carpeta, sin la extensión.
 */
name: string, 
/**
 * Nombre de la carpeta que lo contiene. Vacío en la raíz de un disco.
 */
folder: string, 
/**
 * Etiqueta del idioma de origen.
 */
sourceLanguage: string, 
/**
 * Páginas que tenía la última vez que se abrió.
 */
pages: number, };

export type DraftView = { 
/**
 * Carpeta de las imágenes.
 */
pages: string, 
/**
 * Imágenes que tiene.
 */
count: number, 
/**
 * Nombre propuesto, que no está ocupado.
 */
name: string, 
/**
 * `null` si aún no hay ninguna carpeta donde guardarlo.
 */
destination: DestinationView | null, };

export type DestinationView = { folder: string, 
/**
 * Es una carpeta de OneDrive, que puede dañar la base del proyecto.
 */
synced: boolean, };

export type CreateRequest = { name: string, sourceLanguage: SourceLanguage, targetLanguage: TargetLanguage, };

export type SourceLanguage = "ja" | "en";

export type TargetLanguage = "es-419" | "es-ES";

export type ImportStep = { 
/**
 * Páginas ya guardadas, o que no se pudieron importar.
 */
settled: number, 
/**
 * 0 mientras se comprueba la carpeta.
 */
total: number, };

export type ImportView = { project: ProjectView, 
/**
 * Usa la serie que ya había junto a él con su nombre.
 */
reusedSeries: boolean, 
/**
 * Archivos que hay que revisar. Solo se saben al importar: el proyecto no
 * los guarda.
 */
files: Array<InputFile>, 
/**
 * Por qué no terminó. `null` si terminó o se canceló.
 */
problem: CommandError | null, };

export type DetectStage = "balloons" | "outlines" | "panels" | "kinds" | "texts";

export type DetectStep = { stage: DetectStage, 
/**
 * Páginas o textos terminados.
 */
settled: number, total: number, };

export type DetectView = { project: ProjectView, cancelled: boolean, 
/**
 * Hizo algo. Si no, ya estaba todo al día.
 */
changed: boolean, 
/**
 * Números de las páginas en las que algo falló. Repetir puede resolverlo.
 */
failed: Array<number>, 
/**
 * Números de las páginas que no se admiten por su tamaño.
 */
tooLarge: Array<number>, 
/**
 * Por qué no terminó o qué no se pudo hacer, como leer sin su modelo.
 */
problems: Array<CommandError>, };

export type ModelsView = { 
/**
 * Vacío si está todo instalado.
 */
missing: Array<ModelItem>, 
/**
 * Lo que hay que descargar. Cero si basta con lo ya descargado.
 */
megabytes: number, };

export type ModelItem = { name: string, license: string, licenseUrl: string, };

export type InstallStep = { settled: number, total: number, };

export type InputFile = { page: number, 
/**
 * Nombre, sin su carpeta.
 */
file: string, };
