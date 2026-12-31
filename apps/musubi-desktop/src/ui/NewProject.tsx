import { useEffect, useRef, useState } from "react";
import type {
  CommandError,
  CreateRequest,
  DraftView,
  SourceLanguage,
  TargetLanguage,
} from "../generated/types";
import { Icon } from "./Icon";
import { Modal } from "./Modal";
import { plural } from "./PageList";

const SOURCES: { value: SourceLanguage; label: string }[] = [
  { value: "ja", label: "Japonés" },
  { value: "en", label: "Inglés" },
];
const TARGETS: { value: TargetLanguage; label: string }[] = [
  { value: "es-419", label: "Latinoamérica" },
  { value: "es-ES", label: "España" },
];

/** Datos de un proyecto nuevo, con las imágenes ya elegidas. */
export function NewProject({
  draft,
  error,
  busy,
  importing,
  onPages,
  onDestination,
  onCreate,
  onCancel,
}: {
  draft: DraftView;
  error: CommandError | null;
  busy: boolean;
  /** Se ve el avance en su lugar. Lo escrito se conserva por si falla. */
  importing: boolean;
  /** Elige otras imágenes. */
  onPages: () => void;
  onDestination: () => void;
  onCreate: (request: CreateRequest) => void;
  onCancel: () => void;
}) {
  /** Sin él vale el propuesto, que cambia con las carpetas. */
  const [typed, setTyped] = useState<string | null>(null);
  const [sourceLanguage, setSource] = useState<SourceLanguage>("ja");
  const [targetLanguage, setTarget] = useState<TargetLanguage>("es-419");
  const field = useRef<HTMLInputElement>(null);
  const name = typed ?? draft.name;
  const { destination } = draft;
  useEffect(() => {
    if (!importing) field.current?.select();
  }, [importing]);
  if (importing) return null;
  return (
    <Modal title="Nuevo proyecto" onCancel={onCancel}>
      <form
        className="new-project"
        onSubmit={(event) => {
          event.preventDefault();
          if (!busy && destination) onCreate({ name, sourceLanguage, targetLanguage });
        }}
      >
        <div className="row">
          <span className="label">Páginas</span>
          <span className="value">
            <strong>{draft.pages}</strong>, {plural(draft.count, "imagen", "imágenes")}
          </span>
          <button
            type="button"
            className="button"
            aria-label="Cambiar la carpeta de las páginas"
            disabled={busy}
            onClick={onPages}
          >
            Cambiar
          </button>
        </div>
        <label className="row">
          <span className="label">Nombre</span>
          <input
            ref={field}
            type="text"
            spellCheck={false}
            value={name}
            onChange={(event) => setTyped(event.target.value)}
          />
        </label>
        <div className="row">
          <span className="label">Idioma original</span>
          <Choice
            label="Idioma original"
            options={SOURCES}
            value={sourceLanguage}
            onChange={setSource}
          />
        </div>
        <div className="row">
          <span className="label">Español de</span>
          <Choice
            label="Español de"
            options={TARGETS}
            value={targetLanguage}
            onChange={setTarget}
          />
        </div>
        <div className="row">
          <span className="label">Se guarda en</span>
          <span className="value">
            {destination ? <strong>{destination.folder}</strong> : "Elige una carpeta"}
          </span>
          <button
            type="button"
            className="button"
            aria-label="Cambiar dónde se guarda"
            disabled={busy}
            onClick={onDestination}
          >
            {destination ? "Cambiar" : "Elegir"}
          </button>
        </div>
        {!destination && (
          <p className="problem">
            <Icon name="alert" />
            Las imágenes están en una red. El proyecto tiene que estar en un disco de este equipo.
          </p>
        )}
        {destination?.synced && (
          <p className="problem">
            <Icon name="alert" />
            Es una carpeta de OneDrive, que puede dañar el proyecto al sincronizarlo. Es mejor
            elegir otra.
          </p>
        )}
        <p>Las imágenes se copian: tus archivos no cambian. Los idiomas no se cambian después.</p>
        <div role="alert">
          {error && (
            <p className="problem">
              <Icon name="alert" />
              <span>
                <strong>{error.message}</strong> {error.hint}
              </span>
            </p>
          )}
        </div>
        <div className="answers">
          <button type="button" className="button" disabled={busy} onClick={onCancel}>
            Cancelar
          </button>
          <button
            type="submit"
            className="button primary"
            disabled={busy || !destination || name.trim() === ""}
          >
            Crear el proyecto
          </button>
        </div>
      </form>
    </Modal>
  );
}

function Choice<T extends string>({
  label,
  options,
  value,
  onChange,
}: {
  label: string;
  options: readonly { value: T; label: string }[];
  value: T;
  onChange: (value: T) => void;
}) {
  return (
    <div className="segmented" role="group" aria-label={label}>
      {options.map((option) => (
        <button
          key={option.value}
          type="button"
          aria-pressed={option.value === value}
          onClick={() => onChange(option.value)}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}
