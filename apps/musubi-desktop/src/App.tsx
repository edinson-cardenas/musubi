import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { flushSync } from "react-dom";
import {
  backend,
  finishClosing,
  keepOpen,
  onCloseRequested,
  onDetectStep,
  onInstallStep,
  onImportStep,
} from "./backend";
import type {
  CommandError,
  HomeView,
  Point,
  RegionKind,
  Resolution,
  Shape,
} from "./generated/types";
import { conflictOf } from "./lib/conflicts";
import { addPoint, draftProblem, PROBLEMS, removeLast, removeVertex } from "./lib/contour";
import { Detector } from "./lib/detector";
import { Installer } from "./lib/installer";
import { contourShape } from "./lib/geometry";
import { Importer } from "./lib/importer";
import { ALL_LAYERS, layersFor, textProgress } from "./lib/layers";
import { Leaving } from "./lib/leaving";
import { type Session, toCommandError } from "./lib/session";
import { type Action, actionFor, isControl, isTyping, type Tool } from "./lib/shortcuts";
import type { Screen } from "./lib/steps";
import { fit, scaleFor, type Size, type Viewport, zoomLevel, zoomTo } from "./lib/viewport";
import { Canvas, type CanvasHandle } from "./ui/Canvas";
import { Dialog, type Question } from "./ui/Dialog";
import type { TextFieldHandle } from "./ui/Fields";
import { Inspector } from "./ui/Inspector";
import { LayerPicker } from "./ui/Layers";
import { Messages } from "./ui/Messages";
import { NewProject } from "./ui/NewProject";
import { PageList } from "./ui/PageList";
import { Pages } from "./ui/Pages";
import { InstallDialog } from "./ui/Install";
import { DetectProgress, ImportProgress, InstallProgress } from "./ui/Progress";
import { StatusBar } from "./ui/StatusBar";
import { Toolbar } from "./ui/Toolbar";
import { TopBar } from "./ui/TopBar";
import { Welcome } from "./ui/Welcome";

const ZOOM_STEP = 1.25;

/** Por qué no se ve la imagen, o `null` si Rust sí la puede leer. */
const explainImage = (page: string): Promise<CommandError | null> =>
  backend.explainImage(page).then(() => null, toCommandError);

/** Guarda lo que se esté escribiendo en un campo. */
function commitField() {
  const focused = document.activeElement;
  if (isTyping(focused) && focused instanceof HTMLElement) focused.blur();
}

export function App({ session }: { session: Session }) {
  const state = useSyncExternalStore(session.subscribe, session.snapshot);
  const { project, page, selected, draft } = state;
  const [chosenTool, setTool] = useState<Tool>("select");
  const [panning, setPanning] = useState(false);
  const [newKind, setNewKind] = useState<RegionKind>("dialogueBubble");
  const [layers, setLayers] = useState(ALL_LAYERS);
  /** Paneles ocultos, para dejar todo el ancho a la página. */
  const [bare, setBare] = useState(false);
  const [area, setArea] = useState<Size>({ width: 0, height: 0 });
  /** Píxeles de pantalla por píxel de CSS. */
  const [ratio, setRatio] = useState(window.devicePixelRatio);
  /** Zoom elegido a mano. Sin él, la página se ajusta a la ventana. */
  const [chosenView, setChosenView] = useState<{ page: string; view: Viewport } | null>(null);
  const [activeVertex, setActiveVertex] = useState<{ item: string; index: number } | null>(null);
  const [question, setQuestion] = useState<
    (Question & { answer: (confirmed: boolean) => void }) | null
  >(null);
  const [tip, setTip] = useState<string | null>(null);
  const [announcement, setAnnouncement] = useState("");
  const [home, setHome] = useState<HomeView | null>(null);
  const [homeError, setHomeError] = useState<CommandError | null>(null);
  const [importer] = useState(() => new Importer(backend, session));
  const importing = useSyncExternalStore(importer.subscribe, importer.snapshot);
  const [detector] = useState(() => new Detector(backend, session));
  const detecting = useSyncExternalStore(detector.subscribe, detector.snapshot);
  const [installer] = useState(() => new Installer(backend));
  const installing = useSyncExternalStore(installer.subscribe, installer.snapshot);
  /** Se está preguntando si instalar los modelos. */
  const [offering, setOffering] = useState(false);
  /** Pantalla a la que se ha ido. Sin ella, la de entrada del proyecto. */
  const [visited, setVisited] = useState<Screen | null>(null);
  const screen = visited ?? state.entry;
  const canvas = useRef<CanvasHandle>(null);
  const textField = useRef<TextFieldHandle>(null);
  /** Se está terminando de guardar para salir de la página. */
  const [busy, setBusy] = useState(false);
  const locked = busy || state.locked;
  /** Hay un botón del ratón pulsado, y quizá algo a medio arrastrar. */
  const pressed = useRef(false);

  const tool = panning ? "pan" : chosenTool;
  const view = page ? (chosenView?.page === page.id ? chosenView.view : fit(page, area)) : null;
  const region = page?.regions.find(({ id }) => id === selected) ?? null;
  const item = region ?? page?.panels.find(({ id }) => id === selected) ?? null;
  const vertex = activeVertex && session.currentId(activeVertex.item) === selected ? activeVertex.index : null;

  useEffect(() => {
    if (tip === null) return;
    const timer = setTimeout(() => setTip(null), 5000);
    return () => clearTimeout(timer);
  }, [tip]);

  // El consejo deja de servir en cuanto cambia lo que lo motivó.
  useEffect(() => setTip(null), [draft, page]);

  /** Para pintar una máscara sobre esa misma imagen en otro programa. */
  const copyImagePath = async ({ id, number }: { id: string; number: number }) => {
    setTip(null);
    let message = `Copiada la ruta de la imagen de la página ${number}.`;
    try {
      await backend.copyText(await backend.pageImagePath(id));
    } catch (error) {
      const failure = toCommandError(error);
      message = [failure.message, failure.hint].filter(Boolean).join(" ");
    }
    // El consejo ya se anuncia al lector de pantalla.
    setTip(message);
  };

  // -- Cambios ---------------------------------------------------------------

  const measure = useCallback((size: Size) => {
    setArea(size);
    setRatio(window.devicePixelRatio);
  }, []);

  const setView = (next: Viewport | null) =>
    setChosenView(next && page ? { page: page.id, view: next } : null);

  const draw = (shape: Shape) =>
    session.edit(
      tool === "panel"
        ? { type: "createPanel", shape }
        : { type: "createRegion", kind: newKind, shape },
    );

  /** `id` puede ser de antes de que Rust le diera el definitivo. */
  const isPanel = (id: string): boolean =>
    session.snapshot().page?.panels.some((panel) => panel.id === session.currentId(id)) ?? false;

  const setShape = (id: string, shape: Shape) =>
    session.edit(
      isPanel(id)
        ? { type: "setPanelShape", panel: id, shape }
        : { type: "setRegionShape", region: id, shape },
    );

  const setKind = (kind: RegionKind) => {
    if (!region) setNewKind(kind);
    else if (region.kind !== kind) {
      session.edit({ type: "setRegionKind", region: region.id, kind });
    }
  };

  const remove = (id: string) =>
    session.edit(
      isPanel(id)
        ? { type: "archivePanel", panel: id }
        : { type: "archiveRegion", region: id },
    );

  const resolve = (id: string, resolution: Resolution) => {
    session.edit(
      isPanel(id)
        ? { type: "resolvePanelConflict", panel: id, resolution }
        : { type: "resolveRegionConflict", region: id, resolution },
    );
    const found = page && conflictOf(page, id)?.proposals.length;
    const accepted = found ? "Se usa lo detectado." : "Se quita lo que tenías.";
    setAnnouncement(resolution === "keep" ? "Se deja lo que tenías." : accepted);
    // Sus botones desaparecen, y con ellos el foco.
    canvas.current?.focus();
  };

  const dropVertex = (index: number) => {
    const contour = item?.geometry.contour;
    if (!item || !contour) return;
    const points = removeVertex(contour, index);
    if (points) setShape(item.id, contourShape(points));
    else setTip("Un contorno necesita al menos 3 puntos.");
    setActiveVertex(null);
  };

  /** Añade un punto. El primero decide si el contorno es de la región elegida. */
  const addDraftPoint = (point: Point) => {
    // Uno que ya existe no se sustituye: se edita moviendo sus puntos.
    const target = region && !region.geometry.contour ? region.id : null;
    session.setDraft(addPoint(draft ?? { points: [], region: target }, point));
  };

  const closeDraft = () => {
    if (!draft) return;
    const problem = draftProblem(draft);
    if (problem) {
      setTip(`${PROBLEMS[problem]} Retroceso quita el último punto.`);
      return;
    }
    const shape = contourShape(draft.points);
    session.setDraft(null);
    session.edit(
      draft.region
        ? { type: "setRegionShape", region: draft.region, shape }
        : { type: "createRegion", kind: newKind, shape },
    );
  };

  /** Recorre el historial. Antes entrega lo que se esté escribiendo. */
  const travel = (type: "undo" | "redo") => {
    commitField();
    if (!draft) session[type]();
    else if (type === "undo") session.setDraft(removeLast(draft));
  };

  // -- Navegación ------------------------------------------------------------

  const ask = useCallback(
    (next: Question, signal?: AbortSignal) =>
      new Promise<boolean>((resolve) => {
        const answer = (confirmed: boolean) => {
          setQuestion(null);
          resolve(confirmed);
        };
        signal?.addEventListener("abort", () => answer(false));
        setQuestion({ ...next, answer });
      }),
    [],
  );

  const [leaving] = useState(
    () =>
      new Leaving({
        session,
        commit: () => {
          commitField();
          canvas.current?.cancel();
        },
        ask,
        keepOpen: () => void keepOpen(),
        finishClosing,
        onBusy: setBusy,
      }),
  );

  const show = async (id: string) => {
    if (id !== page?.id && (await leaving.leave())) await session.show(id);
  };
  /** Olvida lo que se contó del proyecto que se deja. */
  const dismissWork = () => {
    importer.dismiss();
    detector.dismiss();
    installer.dismiss();
  };
  const open = async (recent?: number) => {
    dismissWork();
    if (await leaving.leave()) await session.open(recent);
  };
  const close = async () => {
    if (!(await leaving.leave())) return;
    await session.close();
    if (session.snapshot().project) return;
    dismissWork();
    setVisited(null);
  };
  /** Cambia de pantalla. Antes termina lo que esté a medias en la página. */
  const go = async (next: Screen) => {
    if (await leaving.leave()) setVisited(next);
  };
  const openPage = async (id: string) => {
    await show(id);
    // Si no se pudo leer, Páginas dice por qué.
    if (session.snapshot().page?.id === id) setVisited("balloons");
  };
  const complete = async () => {
    if (await leaving.leave()) await importer.complete();
  };
  const detect = async () => {
    if (!(await leaving.leave())) return;
    installer.dismiss();
    await detector.detect();
    await installer.check();
  };
  const install = async (accepted: boolean) => {
    setOffering(false);
    if (!accepted) return;
    await installer.install();
    // Lo que se contó por faltar los modelos ya no vale.
    if (installer.snapshot().outcome === "installed") detector.dismiss();
  };

  // El Inicio se lee al entrar en él: al arrancar y al cerrar un proyecto.
  const atHome = project === null;
  useEffect(() => {
    if (!atHome) return;
    let current = true;
    setHomeError(null);
    backend.readHome().then(
      (next) => current && setHome(next),
      (error: unknown) => current && setHomeError(toCommandError(error)),
    );
    return () => {
      current = false;
    };
  }, [atHome]);

  useEffect(() => {
    if (!atHome) void installer.check();
  }, [atHome, installer]);

  const forget = async (recent: number) => {
    setHomeError(null);
    // Quizá se quita porque no se pudo abrir.
    session.dismiss();
    try {
      const recents = await backend.forgetRecent(recent);
      setHome((shown) => shown && { ...shown, recents });
    } catch (error) {
      setHomeError(toCommandError(error));
    }
  };

  const available = project?.pages.filter((other) => other.unavailable === null) ?? [];
  const position = available.findIndex((other) => other.id === page?.id);
  const step = (offset: 1 | -1) => {
    const next = available[position + offset];
    if (next) void show(next.id);
  };

  useEffect(
    () =>
      onCloseRequested(() => {
        const working = [importer, detector, installer].find((work) => work.snapshot().busy);
        if (!working) return leaving.close();
        // Rust no espera: si tarda, otro intento cierra la ventana. Lo que ya
        // estaba hecho está guardado.
        void working.finish().then(() => leaving.close());
      }),
    [importer, detector, installer, leaving],
  );
  useEffect(() => onImportStep(importer.step), [importer]);
  useEffect(() => onDetectStep(detector.step), [detector]);
  useEffect(() => onInstallStep(installer.step), [installer]);

  // Al bloquear el editor se pierde el foco. Después vuelve a donde estaba o,
  // si ya no existe, al lienzo.
  const focused = useRef<Element | null>(null);
  useLayoutEffect(() => {
    if (locked) {
      focused.current = document.activeElement;
      return;
    }
    const before = focused.current;
    focused.current = null;
    if (!page || document.activeElement !== document.body) return;
    if (before instanceof HTMLElement && before.isConnected && before !== document.body) {
      if (!before.classList.contains("canvas")) return before.focus({ preventScroll: true });
    }
    canvas.current?.focus();
  }, [locked, page, screen]);

  // -- Teclado ---------------------------------------------------------------

  const zoom = (to: "fit" | "actual" | "in" | "out") => {
    if (!page || !view) return;
    if (to === "fit") return setView(null);
    const center = { x: area.width / 2, y: area.height / 2 };
    const scale =
      to === "actual"
        ? scaleFor(1, ratio)
        : view.scale * (to === "in" ? ZOOM_STEP : 1 / ZOOM_STEP);
    setView(zoomTo(view, scale, center, page, area, ratio));
  };

  const cancel = () => {
    if (canvas.current?.cancel()) return;
    if (draft) session.setDraft(null);
    else if (vertex !== null) setActiveVertex(null);
    else if (selected) session.select(null);
    else setTool("select");
  };

  const run = (action: Action) => {
    switch (action.type) {
      case "tool":
        return changeTool(action.tool);
      case "kind":
        return setKind(action.kind);
      case "page":
        return step(action.step);
      case "zoom":
        return zoom(action.to);
      case "undo":
      case "redo":
        return travel(action.type);
      case "remove":
        if (vertex !== null) dropVertex(vertex);
        else if (selected && !draft) remove(selected);
        return;
      case "removeLast":
        return draft ? session.setDraft(removeLast(draft)) : undefined;
      case "panels":
        return togglePanels();
      case "confirm":
        if (draft) return closeDraft();
        // El texto se escribe en un panel.
        if (region) flushSync(() => setBare(false));
        return textField.current?.focus();
      case "cancel":
        return cancel();
    }
  };

  const togglePanels = () => {
    // El foco no puede quedar en algo que se oculta.
    const inside = document.activeElement?.closest(".pages, .inspector");
    if (!bare && inside) canvas.current?.focus();
    setBare(!bare);
  };

  const changeTool = (next: Tool) => {
    if (draft && next !== "contour" && next !== "pan") {
      setTip("Termina el contorno con Intro o descártalo con Esc.");
    } else {
      setTool(next);
      setLayers(layersFor(next, layers));
    }
  };

  const onKey = useRef((_: KeyboardEvent) => {});
  useEffect(() => {
    onKey.current = (event) => {
      if (question || !page || screen !== "balloons" || isTyping(event.target) || event.isComposing) return;
      const action = actionFor(event);
      // Con algo a medio arrastrar solo se puede abandonar. Mientras se lee una
      // página solo se puede pasar a otra.
      if (pressed.current && action?.type !== "cancel") return;
      const travels = action?.type === "undo" || action?.type === "redo";
      if (locked && action?.type !== "page" && !(state.travelling && travels)) return;
      if (event.key === " " && !isControl(event.target)) {
        event.preventDefault();
        setPanning(true);
        return;
      }
      if (!action || (action.type === "confirm" && !draft && isControl(event.target))) return;
      event.preventDefault();
      if (event.repeat && !["zoom", "undo", "redo", "page"].includes(action.type)) return;
      run(action);
    };
  });
  useEffect(() => {
    const down = (event: KeyboardEvent) => onKey.current(event);
    const up = (event: KeyboardEvent) => {
      if (event.key === " ") setPanning(false);
    };
    const release = () => setPanning(false);
    const press = (event: PointerEvent) => {
      pressed.current = event.buttons !== 0;
    };
    const pointer = ["pointerdown", "pointermove", "pointerup", "pointercancel"] as const;
    for (const type of pointer) window.addEventListener(type, press, true);
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    window.addEventListener("blur", release);
    return () => {
      for (const type of pointer) window.removeEventListener(type, press, true);
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
      window.removeEventListener("blur", release);
    };
  }, []);

  // -- Pantalla --------------------------------------------------------------

  /** Encadenar varios pasos del historial no hace falta impedirlo. */
  const noHistory = locked && (busy || !state.travelling);
  const dialog = question ? (
    <Dialog question={question} onAnswer={question.answer} />
  ) : importing.progress ? (
    <ImportProgress progress={importing.progress} onCancel={() => importer.cancel()} />
  ) : detecting.progress ? (
    <DetectProgress progress={detecting.progress} onCancel={() => detector.cancel()} />
  ) : installing.progress ? (
    <InstallProgress progress={installing.progress} onCancel={() => installer.cancel()} />
  ) : offering ? (
    <InstallDialog
      models={installing.models ?? { missing: [], megabytes: 0 }}
      onAnswer={(accepted) => void install(accepted)}
    />
  ) : null;
  if (!project) {
    return (
      <>
        <Welcome
          version={home?.version ?? null}
          recents={home?.recents ?? null}
          opening={state.opening}
          locked={state.opening || importing.busy}
          error={
            homeError ?? state.notice?.error ?? (importing.draft === null ? importing.error : null)
          }
          onOpen={(recent) => {
            setHomeError(null);
            void open(recent);
          }}
          onCreate={() => {
            setHomeError(null);
            session.dismiss();
            void importer.choosePages();
          }}
          onForget={(recent) => void forget(recent)}
        />
        {importing.draft && (
          <NewProject
            draft={importing.draft}
            error={importing.error}
            busy={importing.busy}
            importing={importing.progress !== null}
            onPages={() => void importer.choosePages()}
            onDestination={() => void importer.chooseDestination()}
            onCreate={(request) => void importer.create(request)}
            onCancel={() => importer.dismiss()}
          />
        )}
        {dialog}
      </>
    );
  }
  const topBar = (
    <TopBar
      name={project.name}
      pages={project.pages}
      screen={screen}
      saving={state.saving}
      undo={
        noHistory || screen !== "balloons"
          ? null
          : draft
            ? "Quitar el último punto"
            : state.failure
              ? "Descartar el cambio sin guardar"
              : state.canUndo && `Deshacer: ${state.canUndo.label}`
      }
      redo={
        noHistory || screen !== "balloons" || draft || state.failure
          ? null
          : state.canRedo && `Rehacer: ${state.canRedo.label}`
      }
      onUndo={() => travel("undo")}
      onRedo={() => travel("redo")}
      onHome={() => void close()}
      onScreen={(next) => void go(next)}
    />
  );
  const messages = (
    <Messages
      failure={state.failure}
      notice={state.notice}
      unread={state.unread}
      synced={state.synced}
      tip={tip}
      onCopy={(text) => backend.copyText(text)}
      onRetry={() => session.retry()}
      onDiscard={() => session.discard()}
      onDismiss={() => session.dismiss()}
      onOpenPage={(id) => void openPage(id)}
      onReload={() => session.reload()}
      onSyncedSeen={() => session.acknowledgeSync()}
    />
  );
  if (screen === "pages") {
    return (
      <div className="editor whole">
        {topBar}
        <Pages
          pages={project.pages}
          current={page?.id ?? null}
          importer={importing}
          detector={detecting}
          installer={installing}
          onOpen={(id) => void openPage(id)}
          onDetect={() => void detect()}
          onInstall={() => setOffering(true)}
          onComplete={() => void complete()}
          onDismiss={() => importer.dismiss()}
        >
          {messages}
        </Pages>
        <footer className="statusbar">
          <p className="hint">Doble clic o Intro abre una página en Globos</p>
        </footer>
        {dialog}
      </div>
    );
  }
  return (
    <div className={bare ? "editor bare" : "editor"}>
      {topBar}
      <Toolbar tool={chosenTool} disabled={!page || locked} onTool={changeTool} />
      <PageList
        pages={project.pages}
        current={page?.id ?? null}
        loading={state.loading}
        hidden={bare}
        onShow={(id) => void show(id)}
      />
      <main className="stage">
        <LayerPicker layers={layers} disabled={!page} onChange={setLayers} />
        <div className="board">
          {page && view ? (
            <Canvas
              // El arrastre en curso no puede seguir en otra página.
              key={page.id}
              ref={canvas}
              locked={locked}
              page={page}
              view={view}
              area={area}
              ratio={ratio}
              tool={tool}
              selected={selected}
              vertex={vertex}
              draft={draft}
              layers={layers}
              currentId={session.currentId}
              explainImage={() => explainImage(page.id)}
              onArea={measure}
              onView={setView}
              onSelect={(id) => session.select(id)}
              onVertex={(index) =>
                setActiveVertex(index === null || !selected ? null : { item: selected, index })
              }
              onDraw={draw}
              onShape={setShape}
              onRemoveVertex={dropVertex}
              onPoint={addDraftPoint}
              onCloseDraft={closeDraft}
            />
          ) : (
            !state.notice && (
              <p className="floating" role="status">
                {state.loading ? "Cargando la página…" : "Este proyecto no tiene páginas disponibles."}
              </p>
            )
          )}
          {messages}
        </div>
      </main>
      {page ? (
        <Inspector
          key={page.id}
          locked={locked}
          page={page}
          selected={selected}
          language={project.sourceLanguage}
          newKind={newKind}
          textField={textField}
          stableKey={session.stableKey}
          onSelect={(id) => session.select(id)}
          onNewKind={setNewKind}
          onKind={(_, kind) => setKind(kind)}
          onText={(id, text) => session.edit({ type: "setSourceText", region: id, text })}
          onShape={setShape}
          onRemove={remove}
          onResolve={resolve}
          onOrderRegions={(regions) => session.edit({ type: "orderRegions", regions })}
          onOrderPanels={(panels) => session.edit({ type: "orderPanels", panels })}
          onCopyImagePath={() => void copyImagePath(page)}
          onAnnounce={setAnnouncement}
        />
      ) : (
        <aside className="inspector" />
      )}
      <StatusBar
        tool={tool}
        draft={draft}
        region={region ? page!.regions.indexOf(region) + 1 : null}
        outlined={region?.geometry.contour != null}
        item={item !== null}
        vertex={vertex !== null}
        number={page?.number ?? null}
        total={project.pages.length}
        hasPrevious={position > 0}
        hasNext={position >= 0 && position < available.length - 1}
        zoom={view ? zoomLevel(view, ratio) : null}
        fitted={view !== null && chosenView?.page !== page?.id}
        texts={page && textProgress(page.regions)}
        bare={bare}
        onStep={step}
        onZoom={zoom}
        onPanels={togglePanels}
      />
      <p className="hidden" role="status">
        {announcement}
      </p>
      {dialog}
    </div>
  );
}
