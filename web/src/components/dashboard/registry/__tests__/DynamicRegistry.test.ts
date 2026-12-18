import { describe, it, expect } from 'vitest'
import { deriveDefaultGlobalName } from '../DynamicRegistry'

describe('deriveDefaultGlobalName', () => {
  it('derives PascalCase + Components from extension_id', () => {
    expect(deriveDefaultGlobalName('weather-forecast-v2', 'weather-card')).toBe(
      'WeatherForecastV2Components',
    )
    expect(deriveDefaultGlobalName('image_analyzer_v2', 'image-analyzer')).toBe(
      'ImageAnalyzerV2Components',
    )
  })

  it('falls back to componentType when extension_id is omitted', () => {
    expect(deriveDefaultGlobalName(undefined, 'yolo-detection-card')).toBe(
      'YoloDetectionCardComponents',
    )
    expect(deriveDefaultGlobalName('', '')).toBeUndefined()
  })
})
