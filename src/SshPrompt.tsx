import { useEffect, useState } from 'react'
import * as api from './api'
import { Dialog } from './design/Dialog'
import { Icon } from './design/Icon'

/** Lo que el servidor SSH pregunta mientras se conecta. */
export function SshPrompt() {
  const [asked, setAsked] = useState<api.Asked | null>(null)
  useEffect(() => {
    const stop = api.onPrompt(setAsked)
    return () => void stop.then((f) => f())
  }, [])

  function answer(answers: string[] | null) {
    if (asked) void api.answerPrompt(asked.id, answers)
    setAsked(null)
  }

  const prompt = asked?.prompt
  const title = prompt?.kind === 'host-key' ? 'Servidor SSH desconocido' : prompt?.title || 'SSH'
  return (
    <Dialog open={!!asked} title={title} onClose={() => answer(null)}>
      {prompt?.kind === 'host-key' && (
        <>
          <p>Es la primera vez que te conectas a <code>{prompt.host}</code>. Comprueba que su huella sea esta con quien lo administra:</p>
          <pre className="confirm-sql" tabIndex={0}>{prompt.fingerprint}</pre>
          <p className="hint">Si la aceptas, se guarda en known_hosts y no se vuelve a preguntar.</p>
          <footer>
            <button type="button" data-initial-focus onClick={() => answer(null)}>Cancelar</button>
            <button type="button" className="primary" onClick={() => answer([])}><Icon name="connect" />Es correcta, conectar</button>
          </footer>
        </>
      )}
      {prompt?.kind === 'questions' && (
        <form
          key={asked!.id}
          onSubmit={(e) => {
            e.preventDefault()
            answer(new FormData(e.currentTarget).getAll('answer').map(String))
          }}
        >
          {prompt.instructions && <p>{prompt.instructions}</p>}
          {prompt.questions.map((q, i) => (
            <label key={i}>
              {q.text}
              <input name="answer" type={q.echo ? 'text' : 'password'} autoComplete="off" spellCheck={false} data-initial-focus={i === 0 || undefined} />
            </label>
          ))}
          <p className="hint">Balam no guarda lo que escribas aquí.</p>
          <footer>
            <button type="button" onClick={() => answer(null)}>Cancelar</button>
            <button className="primary">Continuar</button>
          </footer>
        </form>
      )}
    </Dialog>
  )
}
