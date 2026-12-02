import { Icon } from './Icon'

export type Environment = 'local' | 'staging' | 'production'
export const ENVIRONMENTS: Record<Environment, string> = {
  local: 'Local',
  staging: 'Pruebas',
  production: 'Producción',
}

export const EnvBadge = ({ env }: { env: Environment }) => (
  <span className={`env ${env}`}><Icon name={`env-${env}`} />{ENVIRONMENTS[env]}</span>
)
