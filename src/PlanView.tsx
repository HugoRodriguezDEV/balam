import { useState } from 'react'
import type { Plan, PlanNode } from './api'
import { Icon } from './design/Icon'

const number = (n: number) => n.toLocaleString('es-MX', { maximumFractionDigits: n < 10 ? 2 : 0 })

export function PlanView({ plan }: { plan: Plan }) {
  const [original, setOriginal] = useState(false)
  return (
    <div className="plan">
      <div className="grid-bar">
        <span>{plan.actual ? 'Plan real: la consulta se ejecutó' : 'Plan estimado: la consulta no se ejecutó'}</span>
        <span className="push" />
        <button aria-pressed={original} onClick={() => setOriginal(!original)}>Texto original</button>
      </div>
      {original ? <pre tabIndex={0}>{plan.text}</pre> : <ul className="plan-tree"><Step node={plan.root} /></ul>}
    </div>
  )
}

function Step({ node }: { node: PlanNode }) {
  return (
    <li>
      <div className={node.costliest ? 'step costliest' : 'step'}>
        <strong>{node.label}</strong>
        {node.costliest && <span className="failed"><Icon name="warning" />El paso más costoso</span>}
        {node.full_scan && <span className="warn"><Icon name="info" />Recorrido completo</span>}
        {node.misestimated && <span className="warn"><Icon name="info" />Estimación alejada de lo real</span>}
        <span className="numbers">
          {node.share !== null && <span>{Math.round(node.share * 100)} %</span>}
          {node.time_ms !== null && <span>{number(node.time_ms)} ms</span>}
          {node.cost !== null && <span>costo {number(node.cost)}</span>}
          {node.rows !== null && <span>{number(node.rows)} filas estimadas</span>}
          {node.actual_rows !== null && <span>{number(node.actual_rows)} reales</span>}
        </span>
        {node.details.length > 0 && <small>{node.details.join(' · ')}</small>}
      </div>
      {node.children.length > 0 && <ul>{node.children.map((c, i) => <Step key={i} node={c} />)}</ul>}
    </li>
  )
}
