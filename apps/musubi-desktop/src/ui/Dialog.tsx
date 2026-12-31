import { useEffect, useRef } from "react";
import { Modal } from "./Modal";

export interface Question {
  title: string;
  message: string;
  /** Acción que pierde algo. */
  confirm: string;
  cancel: string;
}

/** Pregunta antes de perder algo. Esc y el foco inicial son la opción segura. */
export function Dialog({
  question,
  onAnswer,
}: {
  question: Question;
  onAnswer: (confirmed: boolean) => void;
}) {
  const safe = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    // Al abrirse, un `dialog` enfoca el primer botón, que es el que pierde algo.
    safe.current?.focus();
  }, []);
  return (
    <Modal title={question.title} onCancel={() => onAnswer(false)}>
      <p>{question.message}</p>
      <div className="answers">
        <button type="button" className="button" onClick={() => onAnswer(true)}>
          {question.confirm}
        </button>
        <button type="button" className="button primary" ref={safe} onClick={() => onAnswer(false)}>
          {question.cancel}
        </button>
      </div>
    </Modal>
  );
}
