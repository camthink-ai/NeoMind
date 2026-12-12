import { Activity } from 'lucide-react'
import { getIconForEntity } from './registry'

export interface EntityIconProps {
  type?: string
  className?: string
  size?: number
}

export function EntityIcon({ type, className, size = 24 }: EntityIconProps) {
  if (!type) {
    return (
      <div className={className} style={{ width: size, height: size, display: 'flex', alignItems: 'center', justifyContent: 'center' }}>
        <Activity style={{ width: size, height: size }} />
      </div>
    )
  }

  const IconComponent = getIconForEntity(type)

  return (
    <div className={className} style={{ width: size, height: size, display: 'flex', alignItems: 'center', justifyContent: 'center' }}>
      <IconComponent style={{ width: size, height: size }} />
    </div>
  )
}
