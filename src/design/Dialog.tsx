import { useEffect, useId, useRef, useState, type FormEvent, type ReactNode } from 'react'
import { EnvBadge, type Environment } from './EnvBadge'
import { Icon } from './Icon'

type DialogProps = { open: boolean; title: ReactNode; onClose: () => void; children: ReactNode }

/** `<dialog>` nativo: atrapa el foco, cierra con Esc y devuelve el foco al control de origen. */
export function Dialog({ open, title, onClose, children }: DialogProps) {
  const ref = useRef<HTMLDialogElement>(null)
  const id = useId()
  useEffect(() => {
    const dialog = ref.current!
    if (!open) return dialog.close()
    if (!dialog.open) dialog.showModal()
    // Después de showModal, que enfoca por su cuenta el primer control.
    dialog.querySelector<HTMLElement>('[data-initial-focus]')?.focus()
  }, [open])
  return (
    <dialog
      ref={ref}
      aria-labelledby={id}
      onCancel={(e) => { e.preventDefault(); onClose() }}
      // Algunos WebView cierran el diálogo aunque se cancele el evento: el estado de React se entera igual.
      onClose={() => { if (open) onClose() }}
    >
      <h2 id={id}>{title}</h2>
      {open && children}
    </dialog>
  )
}

type ConfirmProps = {
  open: boolean
  title: string
  env: Environment
  target: string
  /** SQL exacto o, si no hay, qué va a pasar. */
  sql: string
  action: string
  /** Si se indica, hay que escribirlo tal cual para poder confirmar. */
  typeToConfirm?: string
  onConfirm: (typed: string) => void
  onCancel: () => void
}

/** El botón dice lo que hace: «Eliminar la llave x» se confirma con «Eliminar», no con «Ejecutar». */
export function verb(title: string | undefined) {
  const first = title?.trim().split(/\s+/)[0] ?? ''
  return /^[A-ZÁÉÍÓÚ][a-záéíóúñ]+r$/.test(first) ? first : 'Ejecutar'
}

export function ConfirmDialog(props: ConfirmProps) {
  return (
    <Dialog open={props.open} title={props.title} onClose={props.onCancel}>
      <ConfirmBody {...props} />
    </Dialog>
  )
}

function ConfirmBody({ env, target, sql, action, typeToConfirm, onConfirm, onCancel }: ConfirmProps) {
  const [typed, setTyped] = useState('')
  const ready = !typeToConfirm || typed === typeToConfirm

  function submit(e: FormEvent) {
    // Enter dentro del campo no confirma: hay que accionar el botón.
    e.preventDefault()
  }

  return (
    <form onSubmit={submit}>
      <p className="confirm-target"><EnvBadge env={env} /><code>{target}</code></p>
      <pre className="confirm-sql" tabIndex={0}>{sql}</pre>
      {typeToConfirm && (
        <label>
          <span>Escribe <code>{typeToConfirm}</code> para continuar</span>
          <input value={typed} onChange={(e) => setTyped(e.target.value)} spellCheck={false} autoComplete="off" />
        </label>
      )}
      <footer>
        <button type="button" data-initial-focus onClick={onCancel}>Cancelar</button>
        <button type="button" className="danger" disabled={!ready} onClick={() => onConfirm(typed)}><Icon name="warning" />{action}</button>
      </footer>
    </form>
  )
}
