import { type Ref, useEffect, useImperativeHandle, useRef, useState } from "react";
import type { RegionKind, SourceText } from "../generated/types";
import { KINDS } from "../lib/kinds";

export function KindPicker({
  value,
  onChange,
}: {
  value: RegionKind;
  onChange: (kind: RegionKind) => void;
}) {
  return (
    <div className="kinds">
      {KINDS.map(({ kind, label, key, color }) => (
        <button
          key={kind}
          type="button"
          aria-pressed={kind === value}
          aria-keyshortcuts={key}
          title={`${label} (${key})`}
          onClick={() => onChange(kind)}
        >
          <span className="dot" style={{ background: color }} />
          {label}
          <kbd>{key}</kbd>
        </button>
      ))}
    </div>
  );
}

export interface TextFieldHandle {
  focus(): void;
}

/**
 * Texto fuente. Se guarda al salir del campo o con Ctrl+Intro, y vacío queda
 * marcado como «sin texto». Lo que se está escribiendo no se pierde si la
 * página se recarga mientras tanto: si la región ya no está, se intenta guardar
 * igual y el error deja copiarlo.
 */
export function TextField({
  value,
  language,
  onSave,
  ref,
}: {
  value: SourceText;
  language: string;
  onSave: (text: string | null) => void;
  ref: Ref<TextFieldHandle>;
}) {
  const area = useRef<HTMLTextAreaElement>(null);
  const [written, setWritten] = useState<string | null>(null);
  const saved = value.state === "set" ? value.text : "";
  useImperativeHandle(ref, () => ({ focus: () => area.current?.focus() }), []);

  const save = () => {
    if (written === null) return;
    setWritten(null);
    if (written === saved) return;
    if (written.trim() !== "") onSave(written);
    else if (value.state === "set") onSave(null);
  };

  const pending = useRef(save);
  useEffect(() => {
    pending.current = save;
  });
  useEffect(() => () => pending.current(), []);

  return (
    <div className="field text">
      <label htmlFor="source-text">Texto original</label>
      <textarea
        id="source-text"
        ref={area}
        rows={3}
        lang={language}
        spellCheck={false}
        value={written ?? saved}
        placeholder={value.state === "cleared" ? "Marcada sin texto" : "Escribe lo que pone"}
        onChange={(event) => setWritten(event.target.value)}
        onBlur={save}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === "Enter" && event.ctrlKey) {
            event.preventDefault();
            save();
          } else if (event.key === "Escape") {
            // Guarda y devuelve las teclas al lienzo.
            event.stopPropagation();
            event.currentTarget.blur();
          }
        }}
      />
      <div className="under">
        <span>
          {written !== null
            ? "Se guarda al salir o con Ctrl+Intro"
            : value.state === "cleared"
              ? "Sin texto, confirmado"
              : value.state === "unset"
                ? "Falta el texto"
                : ""}
        </span>
        {value.state === "unset" && written === null && (
          <button type="button" className="link" onClick={() => onSave(null)}>
            No tiene texto
          </button>
        )}
      </div>
    </div>
  );
}

/** Medida en píxeles de la página. Se aplica al salir del campo o con Intro. */
export function NumberField({
  label,
  name,
  value,
  min,
  max,
  onChange,
}: {
  label: string;
  name: string;
  value: number;
  min: number;
  max: number;
  onChange: (value: number) => void;
}) {
  const [written, setWritten] = useState<string | null>(null);
  const shown = String(Math.round(value));
  const apply = () => {
    if (written === null) return;
    setWritten(null);
    const number = Number.parseInt(written, 10);
    if (Number.isNaN(number) || String(number) === shown) return;
    onChange(Math.min(Math.max(number, min), max));
  };
  return (
    <label className="measure">
      <span aria-hidden="true">{label}</span>
      <input
        aria-label={name}
        title={name}
        inputMode="numeric"
        value={written ?? shown}
        onChange={(event) => setWritten(event.target.value)}
        onFocus={(event) => event.currentTarget.select()}
        onBlur={apply}
        onKeyDown={(event) => {
          if (event.key === "Enter") apply();
          if (event.key === "Escape") {
            event.stopPropagation();
            setWritten(null);
          }
        }}
      />
    </label>
  );
}
