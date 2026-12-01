/**
 * Line Chart & Area Chart Components
 *
 * Thin wrappers backed by the shared TimeSeriesChartCore engine.
 */

import { memo } from 'react'
import { TimeSeriesChartCore, type TimeSeriesChartCoreProps } from '../shared'

export type LineChartProps = Omit<TimeSeriesChartCoreProps, 'mode'>
export type AreaChartProps = Omit<TimeSeriesChartCoreProps, 'mode' | 'fillArea'>

export const LineChart = memo(function LineChart(props: LineChartProps) {
  return <TimeSeriesChartCore {...props} mode="line" />
})

export const AreaChart = memo(function AreaChart(props: AreaChartProps) {
  return <TimeSeriesChartCore {...props} mode="area" fillArea={true} />
})
