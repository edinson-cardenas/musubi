import { useEffect, useRef } from "react";
import type { ModelsView } from "../generated/types";
import { Modal } from "./Modal";

/** Pregunta antes de descargar. No es una acción que pierda algo, así que el foco está en ella. */
export function InstallDialog({
  models: { missing, megabytes },
  onAnswer,
}: {
  models: ModelsView;
  onAnswer: (confirmed: boolean) => void;
}) {
  const accept = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    accept.current?.focus();
  }, []);
  return (
    <Modal title="Instalar los modelos" onCancel={() => onAnswer(false)}>
      <p>
        Musubi los usa para encontrar los globos y leer los textos en este equipo.{" "}
        {missing.length === 0
          ? "Se comprueban y se descarga otra vez lo que esté dañado."
          : megabytes > 0
            ? `Se descargan ${megabytes} MB de internet, una sola vez.`
            : "Ya están descargados: solo falta prepararlos."}{" "}
        No se envía nada de tus proyectos.
      </p>
      {missing.length > 0 && (
        <details className="licenses">
          <summary>Qué se instala y con qué licencia</summary>
          <ul>
            {missing.map(({ name, license, licenseUrl }) => (
              <li key={name}>
                <strong>{name}</strong> · {license}
                <span className="address">{licenseUrl}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
      <div className="answers">
        <button type="button" className="button" onClick={() => onAnswer(false)}>
          Ahora no
        </button>
        <button
          type="button"
          className="button primary"
          ref={accept}
          onClick={() => onAnswer(true)}
        >
          Instalar
        </button>
      </div>
    </Modal>
  );
}
