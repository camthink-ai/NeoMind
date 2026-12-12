import type { CronTemplate } from './types'

export const CRON_TEMPLATES: CronTemplate[] = [
  { id: 'every_minute', label: 'cronTemplates.everyMinuteLabel', description: 'cronTemplates.everyMinuteDesc', expression: '* * * * *', iconKind: 'timer' },
  { id: 'every_5min', label: 'cronTemplates.every5minLabel', description: 'cronTemplates.every5minDesc', expression: '*/5 * * * *', iconKind: 'timer' },
  { id: 'every_15min', label: 'cronTemplates.every15minLabel', description: 'cronTemplates.every15minDesc', expression: '*/15 * * * *', iconKind: 'timer' },
  { id: 'every_30min', label: 'cronTemplates.every30minLabel', description: 'cronTemplates.every30minDesc', expression: '*/30 * * * *', iconKind: 'timer' },
  { id: 'hourly', label: 'cronTemplates.hourlyLabel', description: 'cronTemplates.hourlyDesc', expression: '0 * * * *', iconKind: 'clock' },
  { id: 'daily_midnight', label: 'cronTemplates.dailyMidnightLabel', description: 'cronTemplates.dailyMidnightDesc', expression: '0 0 * * *', iconKind: 'calendar' },
  { id: 'daily_morning', label: 'cronTemplates.dailyMorningLabel', description: 'cronTemplates.dailyMorningDesc', expression: '0 8 * * *', iconKind: 'calendar' },
  { id: 'daily_evening', label: 'cronTemplates.dailyEveningLabel', description: 'cronTemplates.dailyEveningDesc', expression: '0 20 * * *', iconKind: 'calendar' },
  { id: 'weekly_monday', label: 'cronTemplates.weeklyMondayLabel', description: 'cronTemplates.weeklyMondayDesc', expression: '0 0 * * 1', iconKind: 'calendar' },
  { id: 'monthly', label: 'cronTemplates.monthlyFirstLabel', description: 'cronTemplates.monthlyFirstDesc', expression: '0 0 1 * *', iconKind: 'calendar' },
  { id: 'workdays_morning', label: 'cronTemplates.workdaysMorningLabel', description: 'cronTemplates.workdaysMorningDesc', expression: '0 8 * * 1-5', iconKind: 'calendar' },
]
