import { describe, it, expect, vi } from 'vitest'
import { render, screen } from '@testing-library/react'
import { DashboardToolbar } from '../DashboardToolbar'

vi.mock('@/components/dashboard/DashboardTabBar', () => ({
  DashboardTabBar: () => <div data-testid="dashboard-tab-bar" />,
}))

vi.mock('../ComponentLibrarySidebar', () => ({
  ComponentLibrarySidebar: () => <div data-testid="component-library-sidebar" />,
}))

describe('DashboardToolbar density selector', () => {
  it('renders a borderless h-7 sm:h-7 density select trigger matching adjacent icon buttons on desktop edit mode', () => {
    render(
      <DashboardToolbar
        sortedDashboards={[]}
        currentDashboardId={null}
        layoutMode="sidebar"
        onDashboardSwitch={vi.fn()}
        onDashboardCreate={vi.fn()}
        onDashboardRename={vi.fn()}
        onDashboardDuplicate={vi.fn()}
        onDashboardDelete={vi.fn()}
        onSwitchToSidebar={vi.fn()}
        editMode={true}
        setEditMode={vi.fn()}
        density="normal"
        onDensityChange={vi.fn()}
        isMobile={false}
        setMobileSelectedId={vi.fn()}
        setMobileEditBarOpen={vi.fn()}
        onOpenShare={vi.fn()}
        onToggleFullscreen={vi.fn()}
        componentLibraryOpen={false}
        setComponentLibraryOpen={vi.fn()}
        libraryTab="components"
        onLibraryTabChange={vi.fn()}
        librarySearch=""
        onLibrarySearchChange={vi.fn()}
        filteredLibrary={[]}
        onAddComponent={vi.fn()}
        marketComponents={[]}
        marketLoading={false}
        installedComponents={[]}
        onRefreshMarket={vi.fn()}
        installingId={null}
        onInstall={vi.fn()}
        onUninstall={vi.fn()}
        onRefreshComponent={vi.fn()}
        onSetInstalling={vi.fn()}
        updatesAvailable={{}}
        importDialogOpen={false}
        onImportDialogOpenChange={vi.fn()}
      />
    )

    const trigger = screen.getByLabelText('visualDashboard.density.label')
    expect(trigger.className).toContain('h-7')
    expect(trigger.className).toContain('sm:h-7')
    expect(trigger.className).toContain('border-0')
    expect(trigger.className).toContain('bg-transparent')
  })
})
