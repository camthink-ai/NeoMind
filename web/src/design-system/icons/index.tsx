/**
 * Design System - Icons
 *
 * Unified icon system using lucide-react.
 * Replaces emoji icons with accessible SVG icons.
 */

import {
  // Indicators
  Thermometer,
  Droplets,
  Gauge,
  Battery,
  Lightbulb,
  Power,
  Activity,
  TrendingUp,
  TrendingDown,
  Minus,

  // Device states
  Wifi,
  WifiOff,
  AlertTriangle,
  CheckCircle2,
  XCircle,
  Clock,

  // Controls
  ToggleLeft,
  ToggleRight,

  // Charts
  BarChart3,
  Camera,
  PieChart as PieChartIcon,
  LineChart as LineChartIcon,
  Donut,
  Radar,

  // Misc
  MoreVertical,
  Settings2,
  Copy,
  Check,
  Trash2,
  ArrowDown,
  Plus,
  Home,
  Zap,
  Fan,
  Lock,
  Unlock,
  DoorOpen,
  DoorClosed,
  
  
  Volume2,
  Sun,
  Moon,
  Cloud,
  CloudRain,
  Wind,
  MapPin,
  Calendar,
  List,
  Table,

  // System & Platform
  Cpu,
  Bot,
  Workflow,
  MessageSquare,
  Sparkles,
  Server,
  HardDrive,
  Bluetooth,
  Radio,
  Globe,
  Network,
  Puzzle,
  Database,
  Bell,
  Layers,
  ShieldCheck,
} from 'lucide-react'

// Icon mapping for common entity types
export const entityIcons = {
  // Temperature
  temperature: Thermometer,
  temp: Thermometer,
  thermometer: Thermometer,

  // Humidity
  humidity: Droplets,
  hygro: Droplets,
  moisture: Droplets,

  // Pressure
  pressure: Gauge,
  barometer: Gauge,

  // Energy/Power
  battery: Battery,
  power: Power,
  energy: Zap,
  electricity: Zap,

  // Light
  light: Lightbulb,
  lamp: Lightbulb,
  bulb: Lightbulb,

  // Motion
  motion: Activity,
  presence: Activity,
  occupancy: Activity,

  // Door/Window
  door: DoorOpen,
  window: Minus, // Or use a custom icon
  garage: Home,

  // Lock
  lock: Lock,
  unlock: Unlock,

  // Fan
  fan: Fan,

  // Volume/Brightness
  volume: Volume2,
  brightness: Sun,

  // Weather
  sun: Sun,
  moon: Moon,
  rain: CloudRain,
  wind: Wind,
  cloud: Cloud,

  // Location
  location: MapPin,
  gps: MapPin,

  // Status
  online: Wifi,
  offline: WifiOff,
  error: XCircle,
  warning: AlertTriangle,
  success: CheckCircle2,
  unknown: Minus,

  // Trend
  trendUp: TrendingUp,
  trendDown: TrendingDown,
  trendNeutral: Minus,

  // Time
  time: Clock,
  date: Calendar,

  // Data
  data: Table,
  list: List,

  // Chart
  chart: BarChart3,
  lineChart: LineChartIcon,
  barChart: BarChart3,
  pieChart: PieChartIcon,
  radarChart: Radar,

  // Platform & Connectivity
  cpu: Cpu,
  memory: Layers,
  disk: HardDrive,
  device: Server,
  agent: Bot,
  rule: Zap,
  transform: Workflow,
  message: MessageSquare,
  llm: Sparkles,
  wifi: Wifi,
  bluetooth: Bluetooth,
  cellular: Radio,
  globe: Globe,
  lan: Network,
  network: Network,
  extension: Puzzle,
  database: Database,
  alert: Bell,
  security: ShieldCheck,
} as const

export type EntityIcon = keyof typeof entityIcons

// Default icon fallback
export const DefaultIcon = Activity

const KEYWORD_ICON_RULES: Array<[RegExp, React.ComponentType<{ className?: string; style?: React.CSSProperties }>]> = [
  [/wifi|ssid/i, Wifi],
  [/bluetooth|ble/i, Bluetooth],
  [/cellular|modem|lte|wwan/i, Radio],
  [/host_ip|\bip\b|globe/i, Globe],
  [/network|net_|nic|mqtt|\blan\b|lan_/i, Network],
  [/extension|plugin/i, Puzzle],
  [/database|storage/i, Database],
  [/device/i, Server],
  [/agent/i, Bot],
  [/rule/i, Zap],
  [/transform/i, Workflow],
  [/message/i, MessageSquare],
  [/llm|model|sparkle/i, Sparkles],
  [/uptime|clock/i, Clock],
  [/disk|drive/i, HardDrive],
  [/memory|ram/i, Layers],
  [/cpu|process/i, Cpu],
  [/alert|bell/i, Bell],
]

// Helper to get icon for entity type
export function getIconForEntity(type: string): React.ComponentType<{ className?: string; style?: React.CSSProperties }> {
  const lower = (type || '').toLowerCase()
  const exact = entityIcons[lower as EntityIcon]
  if (exact) {
    return exact as React.ComponentType<{ className?: string; style?: React.CSSProperties }>
  }
  for (const [pattern, icon] of KEYWORD_ICON_RULES) {
    if (pattern.test(lower)) return icon
  }
  return DefaultIcon as React.ComponentType<{ className?: string; style?: React.CSSProperties }>
}

// Helper component for rendering entity icons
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

// Status icons
export const statusIcons = {
  online: { icon: Wifi, color: 'text-success' },
  offline: { icon: WifiOff, color: 'text-muted-foreground' },
  error: { icon: XCircle, color: 'text-error' },
  warning: { icon: AlertTriangle, color: 'text-warning' },
  success: { icon: CheckCircle2, color: 'text-success' },
  loading: { icon: Clock, color: 'text-info animate-spin' },
  unknown: { icon: Minus, color: 'text-muted-foreground' },
} as const

export type StatusIconName = keyof typeof statusIcons

// Action icons
export const actionIcons = {
  settings: Settings2,
  duplicate: Copy,
  delete: Trash2,
  add: Plus,
  more: MoreVertical,
  toggleOn: ToggleRight,
  toggleOff: ToggleLeft,
} as const

export type ActionIconName = keyof typeof actionIcons

// Re-export all lucide icons for convenience
export {
  Thermometer,
  Droplets,
  Gauge,
  Battery,
  Lightbulb,
  Power,
  Activity,
  TrendingUp,
  TrendingDown,
  Minus,
  Wifi,
  WifiOff,
  AlertTriangle,
  CheckCircle2,
  XCircle,
  Clock,
  ToggleLeft,
  ToggleRight,
  BarChart3,
  Camera,
  PieChartIcon,
  LineChartIcon,
  Donut,
  Radar,
  MoreVertical,
  Settings2,
  Copy,
  Check,
  Trash2,
  ArrowDown,
  Plus,
  Home,
  Zap,
  Fan,
  Lock,
  Unlock,
  DoorOpen,
  DoorClosed,
  Volume2,
  Sun,
  Moon,
  CloudRain,
  Wind,
  MapPin,
  Calendar,
  List,
  Table,
}
