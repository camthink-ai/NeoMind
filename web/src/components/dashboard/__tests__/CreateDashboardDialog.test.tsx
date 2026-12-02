import { describe, it, expect, vi } from 'vitest'
import { render, screen, fireEvent, waitFor } from '@testing-library/react'
import { CreateDashboardDialog } from '../CreateDashboardDialog'
import { exportDashboardJson } from '@/lib/dashboardExportImport'
import { buildDashboardFromTemplate } from '@/lib/dashboardTemplates'

describe('CreateDashboardDialog', () => {
  it('submits selected template on Enter and supports selecting Blank Canvas', async () => {
    const onCreateDashboard = vi.fn().mockResolvedValue(undefined)
    const onOpenChange = vi.fn()

    render(
      <CreateDashboardDialog
        open
        onOpenChange={onOpenChange}
        onCreateDashboard={onCreateDashboard}
      />,
    )

    const nameInput = screen.getByLabelText('visualDashboard.createDialog.nameLabel')
    fireEvent.change(nameInput, { target: { value: 'Edge Wall' } })
    fireEvent.submit(nameInput.closest('form')!)

    await waitFor(() => {
      expect(onCreateDashboard).toHaveBeenCalledTimes(1)
    })
    const payload = onCreateDashboard.mock.calls[0][0]
    expect(payload.name).toBe('Edge Wall')
    expect(payload.components).toHaveLength(24)
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  it('validates pasted JSON and shows component breakdown before import', async () => {
    const onCreateDashboard = vi.fn().mockResolvedValue(undefined)
    const onOpenChange = vi.fn()

    render(
      <CreateDashboardDialog
        open
        initialTab="import"
        onOpenChange={onOpenChange}
        onCreateDashboard={onCreateDashboard}
      />,
    )

    const sample = buildDashboardFromTemplate('system-health', 'Exported Edge')
    const json = exportDashboardJson({
      ...sample,
      id: 'dash_x',
      createdAt: 1,
      updatedAt: 2,
    })

    const textarea = screen.getByLabelText('visualDashboard.createDialog.orPasteJson')
    fireEvent.change(textarea, { target: { value: json } })

    expect(screen.getByText('6× led-indicator')).toBeInTheDocument()
    expect(screen.getByText('5× value-card')).toBeInTheDocument()
    expect(screen.getByText('2× gauge')).toBeInTheDocument()

    const overrideInput = screen.getByLabelText('visualDashboard.createDialog.nameOverrideLabel')
    fireEvent.change(overrideInput, { target: { value: 'Imported Copy' } })

    fireEvent.click(screen.getByText('visualDashboard.createDialog.importButton'))
    await waitFor(() => {
      expect(onCreateDashboard).toHaveBeenCalledTimes(1)
    })
    expect(onCreateDashboard.mock.calls[0][0].name).toBe('Imported Copy')
    expect(onCreateDashboard.mock.calls[0][0].components).toHaveLength(24)
  })

  it('supports switching to Blank Canvas and toggling sidebar mode tabs cleanly', async () => {
    const onCreateDashboard = vi.fn().mockResolvedValue(undefined)
    const onOpenChange = vi.fn()

    render(
      <CreateDashboardDialog
        open
        onOpenChange={onOpenChange}
        onCreateDashboard={onCreateDashboard}
      />,
    )

    // Switch sidebar to Import and back to Template
    fireEvent.click(screen.getByText('visualDashboard.createDialog.tabImport'))
    expect(screen.getByLabelText('visualDashboard.createDialog.orPasteJson')).toBeInTheDocument()

    fireEvent.click(screen.getByText('visualDashboard.createDialog.tabTemplate'))
    fireEvent.click(screen.getByText('visualDashboard.templates.blankName'))
    fireEvent.click(screen.getByText('visualDashboard.createDialog.createButton'))

    await waitFor(() => {
      expect(onCreateDashboard).toHaveBeenCalledTimes(1)
    })
    expect(onCreateDashboard.mock.calls[0][0].components).toHaveLength(0)
  })
})
