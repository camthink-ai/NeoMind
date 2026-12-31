/**
 * NeoMind AI Agents Page
 *
 * User-defined AI Agents for autonomous IoT automation.
 * Card grid layout with detail dialog for viewing individual agent details.
 * Uses WebSocket events for real-time agent status updates.
 * Also includes System Memory tab for viewing aggregated memory.
 */

import { useState, useCallback, useEffect, useRef, useMemo } from "react"
import { useStore } from "@/store"
import { useDataVersion } from "@/hooks/useDataVersion"
import { useLocation, useNavigate } from "react-router-dom"
import { useTranslation } from "react-i18next"
import { AgentEditor } from "@/components/agents/editor"
import { PageLayout } from "@/components/layout/PageLayout"
import { BuiltinModelWizard } from "@/components/llm/BuiltinModelWizard"
import { PageTabsBar, PageTabsContent, Pagination, SearchInput } from "@/components/shared"
import { LoadingState } from "@/components/shared/LoadingState"
import { api } from "@/lib/api"
import { useToast } from "@/hooks/use-toast"
import { confirm } from "@/hooks/use-confirm"
import { useEvents } from "@/hooks/useEvents"
import { useErrorHandler } from "@/hooks/useErrorHandler"
import { showErrorToast } from "@/lib/error-messages"
import { useIsMobile } from "@/hooks/useMobile"
import { Sparkles, Plus, Brain, Cpu, Settings, BookOpen, Edit, Play, Trash2, FileText, Wrench, Download, Server, FlaskConical, Upload } from "lucide-react"
import { Button } from "@/components/ui/button"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { debounce } from "@/lib/utils/async"
import type { ToolSourceFilter } from "./agents-components/ToolsPanel"
import { EmptyState } from "@/components/shared/EmptyState"
import type { AiAgent, AiAgentDetail } from "@/types"
import { useAgentEditSession } from "./agents-components/useAgentEditSession"
import type { AgentExecutionStartedEvent, AgentExecutionCompletedEvent, AgentThinkingEvent } from "@/lib/events"

// Import components
import { AgentCard } from "./agents-components/AgentCard"
import { ExecutionDetailDialog } from "./agents-components/ExecutionDetailDialog"
import { AgentDetailPanel } from "./agents-components/AgentDetailPanel"
import { MemoryPanel, MemoryPanelRef } from "./agents-components/MemoryPanel"
import { SkillsPanel, type SkillsPanelHandle } from "./agents-components/SkillsPanel"
import { ToolsPanel } from "./agents-components/ToolsPanel"
import {
  FullScreenDialog,
  FullScreenDialogHeader,
  FullScreenDialogContent,
  FullScreenDialogMain,
} from "@/components/automation/dialog/FullScreenDialog"

export function AgentsPage() {
  const { t: tCommon } = useTranslation('common')
  const { t: tAgent } = useTranslation('agents')
  const { toast } = useToast()
  const { handleError } = useErrorHandler()
  const location = useLocation()
  const navigate = useNavigate()

  // LLM backend presence — drives the no-backend setup banner (agents are
  // inert without a model).
  const llmBackends = useStore((s) => s.llmBackends)
  const llmBackendLoading = useStore((s) => s.llmBackendLoading)
  const loadBackends = useStore((s) => s.loadBackends)
  const openSettings = useStore((s) => s.openSettings)
  useEffect(() => { loadBackends() }, [loadBackends])
  const [agentWizardOpen, setAgentWizardOpen] = useState(false)

  // Determine active tab from URL path
  const getTabFromPath = () => {
    if (location.pathname.includes('/agents/memory')) {
      return 'memory'
    }
    if (location.pathname.includes('/agents/skills')) {
      return 'skills'
    }
    if (location.pathname.includes('/agents/tools')) {
      return 'tools'
    }
    return 'agents'
  }
  const activeTab = getTabFromPath()

  // Handle tab change by navigating to the appropriate URL
  const handleTabChange = (tab: string) => {
    if (tab === 'memory') {
      navigate('/agents/memory')
    } else if (tab === 'skills') {
      navigate('/agents/skills')
    } else if (tab === 'tools') {
      navigate('/agents/tools')
    } else {
      navigate('/agents')
    }
  }

  // Dialog states
  const [executionDetailOpen, setExecutionDetailOpen] = useState(false)
  const [detailDialogOpen, setDetailDialogOpen] = useState(false)

  // Dialog data states
  const [detailAgentId, setDetailAgentId] = useState('')
  const [detailExecutionId, setDetailExecutionId] = useState('')

  const [selectedAgent, setSelectedAgent] = useState<AiAgentDetail | null>(null)

  // Race-safe edit/create session (unified entry; ignores late GETs)
  const editSession = useAgentEditSession({
    getAgent: (id) => api.getAgent(id),
    updateAgent: (id, patch) => api.updateAgent(id, patch),
    createAgent: (draft) => api.createAgent(draft),
    onSaved: () => loadItems(),
    onLoadError: (error) => {
      handleError(error, { operation: 'Load agent details', showToast: false })
      showErrorToast(toast, error, tCommon('failed'))
    },
  })

  // Data state
  const [agents, setAgents] = useState<AiAgent[]>([])
  const [loading, setLoading] = useState(false)
  const [memoryRefreshKey, _setMemoryRefreshKey] = useState(0)
  const memoryPanelRef = useRef<MemoryPanelRef>(null)
  const skillsPanelRef = useRef<SkillsPanelHandle>(null)

  // Skills pagination state (lifted from SkillsPanel for PageLayout footer)
  const [skillsPagination, setSkillsPagination] = useState<{
    total: number
    pageSize: number
    currentPage: number
    onPageChange: (page: number) => void
    loading: boolean
  }>({ total: 0, pageSize: 10, currentPage: 1, onPageChange: () => {}, loading: false })
  const handleSkillsPaginationChange = useCallback((info: typeof skillsPagination) => {
    setSkillsPagination(info)
  }, [])

  // Tools tab: lifted pagination + search state. Search input lives in the
  // PageTabsBar actionsExtra (top-right) like Data Explorer; the actual filter
  // runs client-side inside ToolsPanel.
  const [toolsPagination, setToolsPagination] = useState<{
    total: number
    pageSize: number
    currentPage: number
    onPageChange: (page: number) => void
    loading: boolean
  }>({ total: 0, pageSize: 10, currentPage: 1, onPageChange: () => {}, loading: false })
  const handleToolsPaginationChange = useCallback((info: typeof toolsPagination) => {
    setToolsPagination(info)
  }, [])
  const [toolsSearch, setToolsSearch] = useState("")
  const [toolsDebouncedSearch, setToolsDebouncedSearch] = useState("")
  const [toolsSourceFilter, setToolsSourceFilter] = useState<ToolSourceFilter>('all')
  const updateToolsSearch = useMemo(() => debounce(setToolsDebouncedSearch, 300), [])
  useEffect(() => {
    updateToolsSearch(toolsSearch)
  }, [toolsSearch, updateToolsSearch])
  // Clear search + filter when leaving the tools tab so they don't leak across tabs.
  useEffect(() => {
    if (activeTab !== 'tools') {
      setToolsSearch("")
      setToolsDebouncedSearch("")
      setToolsSourceFilter('all')
    }
  }, [activeTab])

  // Track executing agents for real-time updates with timestamps for timeout
  const [executingAgents, setExecutingAgents] = useState<Map<string, number>>(new Map())
  // Track current thinking state per agent
  const [agentThinking, setAgentThinking] = useState<Record<string, string>>({})
  // Throttle thinking updates to reduce re-renders (200ms interval)
  const lastThinkingUpdateRef = useRef(0)
  const pendingThinkingRef = useRef<Record<string, string>>({})
  const handleErrorRef = useRef(handleError)
  handleErrorRef.current = handleError

  // Fetch agents list only (fast)
  const loadItems = useCallback(async () => {
    setLoading(true)
    try {
      const agentsData = await api.listAgents()

      // Sort by created_at descending (newest first)
      setAgents((agentsData.agents || []).sort((a, b) =>
        new Date(b.created_at).getTime() - new Date(a.created_at).getTime()
      ))
    } catch (error) {
      handleErrorRef.current(error, { operation: 'Load agents', showToast: false })
    } finally {
      setLoading(false)
    }
  }, [])

  // Load items on mount
  const dataVersion = useDataVersion('agents', 'skills')
  useEffect(() => {
    loadItems()
  }, [loadItems, dataVersion])

  // Listen to WebSocket events for real-time agent status updates
  useEvents({
    enabled: true,
    eventTypes: ['AgentExecutionStarted', 'AgentExecutionCompleted', 'AgentThinking'],
    onConnected: (connected) => {
      if (!connected) {
        // Connection lost - clear all executing states and reset agent statuses
        setExecutingAgents(new Map())
        pendingThinkingRef.current = {}
        setAgentThinking({})
        // Reset executing status in agents list - will be refreshed when reconnecting
        setAgents(prev => prev.map(agent =>
          agent.status === 'Executing'
            ? { ...agent, status: 'Active' as const, currentThinking: null }
            : { ...agent, currentThinking: null }
        ))
        // Also reset selected agent if present
        setSelectedAgent(prev => prev?.status === 'Executing'
          ? { ...prev, status: 'Active', currentThinking: null }
          : prev
        )
      } else {
        // Connection restored - refresh agent status from server
        loadItems()
      }
    },
    onEvent: (event) => {
      const _eventData = event.data as { agent_id?: string }

      switch (event.type) {
        case 'AgentExecutionStarted': {
          const startedData = (event as AgentExecutionStartedEvent).data
          // Add to executing map with timestamp
          setExecutingAgents(prev => new Map(prev).set(startedData.agent_id, Date.now()))

          // Update the specific agent's status in the list
          setAgents(prev => prev.map(agent =>
            agent.id === startedData.agent_id
              ? { ...agent, status: 'Executing' as const }
              : agent
          ))

          // Update selected agent if it's the same one
          if (selectedAgent?.id === startedData.agent_id) {
            setSelectedAgent(prev => prev ? { ...prev, status: 'Executing' } : null)
          }
          break
        }

        case 'AgentExecutionCompleted': {
          const completedData = (event as AgentExecutionCompletedEvent).data

          // Remove from executing map immediately
          setExecutingAgents(prev => {
            const next = new Map(prev)
            next.delete(completedData.agent_id)
            return next
          })

          // Clear thinking state immediately
          setAgentThinking(prev => {
            const next = { ...prev }
            delete next[completedData.agent_id]
            return next
          })

          // Immediately update the agent's status in the list to Active or Error
          const newStatus: AiAgent['status'] = completedData.success ? 'Active' : 'Error'
          setAgents(prev => prev.map(agent =>
            agent.id === completedData.agent_id
              ? { ...agent, status: newStatus }
              : agent
          ))
          // Silent refresh — stats/freshness catch up without a full reload.
          // Explicitly sync optional fields (`warnings`, `channel_readiness`,
          // `latest_output`) so cleared warnings don't stick around from `{ ...prev, ...fresh }`.
          api.getAgent(completedData.agent_id).then((fresh) => {
            const mergeFresh = <T extends AiAgent>(prevItem: T): T => ({
              ...prevItem,
              ...fresh,
              warnings: fresh.warnings,
              channel_readiness: fresh.channel_readiness,
              latest_output: fresh.latest_output,
            })
            setAgents(prev => prev.map(a => a.id === fresh.id ? mergeFresh(a) : a))
            setSelectedAgent(prev => prev?.id === fresh.id ? mergeFresh(prev) : prev)
          }).catch(() => {})

          // Update selected agent if it's the same one
          if (selectedAgent?.id === completedData.agent_id) {
            setSelectedAgent(prev => prev ? {
              ...prev,
              status: newStatus
            } : null)
          }
          break
        }

        case 'AgentThinking': {
          const thinkingData = (event as AgentThinkingEvent).data
          // Buffer thinking update and flush at most every 200ms
          pendingThinkingRef.current[thinkingData.agent_id] = thinkingData.description
          const now = Date.now()
          if (now - lastThinkingUpdateRef.current >= 200) {
            lastThinkingUpdateRef.current = now
            const pending = { ...pendingThinkingRef.current }
            pendingThinkingRef.current = {}
            setAgentThinking(prev => ({ ...prev, ...pending }))
          }
          break
        }
      }
    },
  })

  // Auto-cleanup: Remove agents from executing state after timeout (5 minutes)
  useEffect(() => {
    const EXECUTION_TIMEOUT_MS = 5 * 60 * 1000 // 5 minutes

    const interval = setInterval(() => {
      const now = Date.now()
      const expiredIds: string[] = []

      setExecutingAgents(prev => {
        const next = new Map<string, number>()
        let hasChanges = false

        prev.forEach((timestamp, agentId) => {
          if (now - timestamp > EXECUTION_TIMEOUT_MS) {
            hasChanges = true
            expiredIds.push(agentId)
          } else {
            next.set(agentId, timestamp)
          }
        })

        return hasChanges ? next : prev
      })

      // Clean up thinking state and reload outside of setState callback
      if (expiredIds.length > 0) {
        setAgentThinking(prev => {
          const next = { ...prev }
          for (const id of expiredIds) {
            delete next[id]
          }
          return next
        })
        loadItems()
      }
    }, 30000) // Check every 30 seconds

    return () => clearInterval(interval)
  }, [loadItems])

  // Handlers
  const handleCreate = () => {
    editSession.openCreate()
  }

  const handleEdit = (agent: AiAgent) => {
    void editSession.openEdit(agent.id)
  }

  const handleDelete = async (agent: AiAgent) => {
    const confirmed = await confirm({
      title: tCommon('delete'),
      description: tAgent('deleteConfirm'),
      confirmText: tCommon('delete'),
      cancelText: tCommon('cancel'),
      variant: "destructive"
    })
    if (!confirmed) return

    try {
      await api.deleteAgent(agent.id)
      await loadItems()
      if (selectedAgent?.id === agent.id) {
        setSelectedAgent(null)
        setDetailDialogOpen(false)
      }
      toast({
        title: tCommon('success'),
        description: tAgent('agentDeleted'),
      })
    } catch (error) {
      handleError(error, { operation: 'Delete agent', showToast: true })
      showErrorToast(toast, error, tCommon('failed'))
    }
  }

  const handleToggleStatus = async (agent: AiAgent) => {
    try {
      const isRunningOrActive =
        agent.status === 'Active' ||
        agent.status === 'Executing' ||
        agent.status === 'Completed'
      const newStatus = isRunningOrActive ? 'paused' : 'active'
      await api.setAgentStatus(agent.id, newStatus)
      await loadItems()
    } catch (error) {
      handleError(error, { operation: 'Toggle agent status', showToast: true })
      showErrorToast(toast, error, tCommon('failed'))
    }
  }

  const handleExecute = async (agent: AiAgent) => {
    const prevStatus = agent.status
    // Immediately mark as executing for responsive UI (both grid and detail header)
    setAgents(prev => prev.map(a =>
      a.id === agent.id ? { ...a, status: 'Executing' } : a
    ))
    setSelectedAgent(prev =>
      prev?.id === agent.id ? { ...prev, status: 'Executing' } : prev
    )
    setExecutingAgents(prev => new Map(prev).set(agent.id, Date.now()))

    try {
      // API returns immediately — execution runs in background
      await api.executeAgent(agent.id)
      toast({
        title: tCommon('success'),
        description: tAgent('executionStarted', { id: agent.name }),
      })
    } catch (error) {
      // Revert to original status on error (not hardcoded 'Active')
      setAgents(prev => prev.map(a =>
        a.id === agent.id ? { ...a, status: prevStatus } : a
      ))
      setSelectedAgent(prev =>
        prev?.id === agent.id ? { ...prev, status: prevStatus } : prev
      )
      setExecutingAgents(prev => {
        const next = new Map(prev)
        next.delete(agent.id)
        return next
      })
      handleError(error, { operation: 'Execute agent', showToast: true })
      showErrorToast(toast, error, tCommon('failed'))
    }
  }

  const handleSave = async (draft: import('@/types').AgentSpecDraft) => {
    try {
      await editSession.save(draft)
      // Toast is shown by AgentEditorV2 — don't duplicate here
    } catch (error) {
      handleError(error, { operation: 'Save agent', showToast: false })
      throw error
    }
  }

  // Open execution detail dialog
  const handleViewExecutionDetail = (agentId: string, executionId: string) => {
    setDetailAgentId(agentId)
    setDetailExecutionId(executionId)
    setExecutionDetailOpen(true)
  }

  // Open detail dialog for an agent
  const handleViewDetail = async (agent: AiAgent) => {
    try {
      const detail = await api.getAgent(agent.id)
      setSelectedAgent(detail)
      setDetailDialogOpen(true)
    } catch (error) {
      handleError(error, { operation: 'Load agent details for panel', showToast: false })
      showErrorToast(toast, error, tCommon('failed'))
    }
  }

  // Edit from detail: same race-safe openEdit as the card entry point
  const handleEditFromDetail = (agent: AiAgentDetail) => {
    setDetailDialogOpen(false)
    void editSession.openEdit(agent.id)
  }

  // Note: detail data is loaded solely by handleViewDetail. The dialog's only
  // open path is through that handler (which fetches fresh data each click),
  // so no separate refresh effect is needed.

  // Merge executing state from WebSocket with agent data (memoized to avoid re-rendering all cards)
  // Only show Executing if agent is currently executing AND not paused/error in database
  const agentsWithExecutingStatus = useMemo(() => agents.map(agent => {
    // If agent is paused or error in database, don't override with executing state
    if (agent.status === 'Paused' || agent.status === 'Error') {
      return {
        ...agent,
        currentThinking: null
      };
    }
    // Show Executing only if in executing set and currently Active/Executing in database
    return {
      ...agent,
      status: executingAgents.has(agent.id) ? 'Executing' : agent.status,
      currentThinking: executingAgents.has(agent.id) ? (agentThinking[agent.id] || null) : null
    };
  }), [agents, executingAgents, agentThinking])

  const isMobile = useIsMobile()

  // Pagination state
  const AGENTS_PER_PAGE = 10
  const [agentsPage, setAgentsPage] = useState(1)

  // Reset pagination when agents change
  useEffect(() => {
    setAgentsPage(1)
  }, [agents.length])

  // Paginated agents
  // On mobile: show cumulative data (all pages up to current)
  // On desktop: show only current page
  const paginatedAgents = useMemo(() => {
    if (isMobile) {
      return agentsWithExecutingStatus.slice(0, agentsPage * AGENTS_PER_PAGE)
    } else {
      const startIndex = (agentsPage - 1) * AGENTS_PER_PAGE
      return agentsWithExecutingStatus.slice(startIndex, startIndex + AGENTS_PER_PAGE)
    }
  }, [agentsWithExecutingStatus, agentsPage, isMobile])

  const tabs = [
    { value: 'agents', label: tAgent('tabs.agents'), icon: <Cpu className="h-4 w-4" /> },
    { value: 'memory', label: tAgent('tabs.memory'), icon: <Brain className="h-4 w-4" /> },
    { value: 'skills', label: tAgent('tabs.skills'), icon: <BookOpen className="h-4 w-4" /> },
    { value: 'tools', label: tAgent('tabs.tools'), icon: <Wrench className="h-4 w-4" /> },
  ]

  const tabActions = activeTab === 'agents' && agents.length > 0
    ? [{ label: tAgent('createAgent'), icon: <Plus className="h-4 w-4" />, onClick: handleCreate }]
    : activeTab === 'memory'
    ? [
        { label: tAgent('systemMemory.custom.create', 'Add File'), icon: <FileText className="h-4 w-4" />, onClick: () => memoryPanelRef.current?.openCreateFile() },
        { label: tAgent('systemMemory.config.title', 'Config'), icon: <Settings className="h-4 w-4" />, onClick: () => openSettings('ai-memory') },
      ]
    : activeTab === 'skills'
    ? [
        { label: tAgent('skills.createSkill', 'Add Skill'), icon: <Plus className="h-4 w-4" />, onClick: () => skillsPanelRef.current?.openCreate() },
      ]
    : []

  const tabSecondaryActions = activeTab === 'skills'
    ? [
        {
          label: tAgent('skills.matchTester', 'Match Tester'),
          icon: <FlaskConical className="h-4 w-4" />,
          onClick: () => skillsPanelRef.current?.openMatchTester(),
        },
        {
          label: tAgent('skills.importBtn', 'Import'),
          icon: <Upload className="h-4 w-4" />,
          onClick: () => skillsPanelRef.current?.openImport(),
        },
        {
          label: tAgent('skills.exportBtn', 'Export All'),
          icon: <Download className="h-4 w-4" />,
          onClick: () => skillsPanelRef.current?.exportAll(),
          disabled: skillsPagination.total === 0,
        },
      ]
    : []

  const skillsActionsExtra = activeTab === 'tools' ? (
    <div className="flex w-full min-w-0 items-center gap-2">
      <Select value={toolsSourceFilter} onValueChange={(v) => setToolsSourceFilter(v as ToolSourceFilter)}>
        <SelectTrigger className="h-10 w-32 shrink-0 md:h-9 md:w-[140px]">
          <SelectValue placeholder={tAgent('detail.toolsFilterAllSources', 'All sources')} />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="all">{tAgent('detail.toolsFilterAllSources', 'All sources')}</SelectItem>
          <SelectItem value="built-in">{tAgent('detail.toolsSourceBuiltIn')}</SelectItem>
          <SelectItem value="extension">{tAgent('detail.toolsSourceExtension')}</SelectItem>
        </SelectContent>
      </Select>
      <SearchInput
        value={toolsSearch}
        onChange={setToolsSearch}
        placeholder={tAgent('detail.toolsSearchPlaceholder', 'Search tools…')}
        aria-label={tAgent('detail.toolsSearchPlaceholder', 'Search tools…')}
        className="min-w-0 flex-1 md:w-[240px] md:flex-none"
      />
    </div>
  ) : undefined

  return (
    <PageLayout
      title={tAgent('title')}
      headerContent={
          <PageTabsBar
            tabs={tabs}
            activeTab={activeTab}
            onTabChange={handleTabChange}
            actions={tabActions}
            secondaryActions={tabSecondaryActions}
            actionsExtra={skillsActionsExtra}
          />
      }
      hideFooterOnMobile
      footer={
        activeTab === 'agents' && agents.length > AGENTS_PER_PAGE ? (
          <Pagination
            total={agents.length}
            pageSize={AGENTS_PER_PAGE}
            currentPage={agentsPage}
            onPageChange={setAgentsPage}
          />
        ) : activeTab === 'skills' && skillsPagination.total > skillsPagination.pageSize ? (
          <Pagination
            total={skillsPagination.total}
            pageSize={skillsPagination.pageSize}
            currentPage={skillsPagination.currentPage}
            onPageChange={skillsPagination.onPageChange}
            isLoading={skillsPagination.loading}
          />
        ) : activeTab === 'tools' && toolsPagination.total > toolsPagination.pageSize ? (
          <Pagination
            total={toolsPagination.total}
            pageSize={toolsPagination.pageSize}
            currentPage={toolsPagination.currentPage}
            onPageChange={toolsPagination.onPageChange}
            isLoading={toolsPagination.loading}
          />
        ) : undefined
      }
    >
      <PageTabsContent value="agents" activeTab={activeTab}>
        {agents.length === 0 && loading ? (
          <LoadingState variant="page" />
        ) : agents.length === 0 ? (
          /* Card container matching the table pages' empty state — the
             floating-in-whitespace variant broke the page rhythm. */
          <div className="flex min-h-[420px] items-center justify-center rounded-lg border bg-card">
            {llmBackends.length === 0 && !llmBackendLoading ? (
              /* No backend — same empty-state visual, but the guidance swaps:
                 agents are inert without a model, so the CTAs lead with model
                 setup; creating an agent first stays reachable via text link. */
              <div className="text-center max-w-md px-6">
                <div className="mx-auto mb-5 flex size-14 items-center justify-center rounded-xl border border-border bg-muted-30 text-foreground">
                  <Sparkles className="size-7" strokeWidth={1.75} />
                </div>
                <h2 className="mb-2 text-lg font-semibold tracking-tight">{tAgent('noAgents')}</h2>
                <p className="text-sm text-muted-foreground mb-6 leading-relaxed">
                  {tAgent('noAgentsNoBackendDesc')}
                </p>
                <div className="flex items-center justify-center gap-3">
                  <Button className="h-11 sm:h-10 gap-2" onClick={() => setAgentWizardOpen(true)}>
                    <Download className="h-4 w-4" />
                    {tCommon('llmGuide.builtinShort')}
                  </Button>
                  <Button variant="secondary" className="h-11 sm:h-10 gap-2" onClick={() => openSettings('llm')}>
                    <Server className="h-4 w-4" />
                    {tCommon('llmGuide.ownShort')}
                  </Button>
                </div>
                <BuiltinModelWizard
                  open={agentWizardOpen}
                  onOpenChange={setAgentWizardOpen}
                  onActivated={() => { setAgentWizardOpen(false); loadBackends() }}
                  onModelsChanged={() => { loadBackends() }}
                />
              </div>
            ) : (
              <EmptyState
                icon={<Sparkles className="h-12 w-12" strokeWidth={1.75} />}
                title={tAgent('noAgents')}
                description={tAgent('noAgentsDesc')}
                action={{
                  label: tAgent('createAgent'),
                  onClick: handleCreate,
                }}
              />
            )}
          </div>
        ) : (
          <div className={isMobile
            ? "grid grid-cols-1 gap-2"
            : "grid grid-cols-[repeat(auto-fill,minmax(max(25%_-_1rem,280px),1fr))] gap-5"
          }>
            {paginatedAgents.map((agent, index) => (
              <div
                key={agent.id}
                className="animate-fade-in-up motion-reduce:animate-none"
                style={{ animationDelay: `${Math.min(index, 12) * 40}ms`, animationFillMode: 'both' }}
              >
                <AgentCard
                  agent={agent}
                  onToggleStatus={handleToggleStatus}
                  onExecute={handleExecute}
                  onEdit={handleEdit}
                  onDelete={handleDelete}
                  onClick={() => handleViewDetail(agent)}
                />
              </div>
            ))}
          </div>
        )}
      </PageTabsContent>

      <PageTabsContent value="memory" activeTab={activeTab}>
        <MemoryPanel ref={memoryPanelRef} refreshKey={memoryRefreshKey} />
      </PageTabsContent>

      <PageTabsContent value="skills" activeTab={activeTab}>
        <SkillsPanel ref={skillsPanelRef} onPaginationChange={handleSkillsPaginationChange} />
      </PageTabsContent>

      <PageTabsContent value="tools" activeTab={activeTab}>
        <ToolsPanel
          onPaginationChange={handleToolsPaginationChange}
          searchQuery={toolsDebouncedSearch}
          sourceFilter={toolsSourceFilter}
        />
      </PageTabsContent>

      {/* Agent Editor */}
      <AgentEditor
        open={editSession.open}
        onOpenChange={editSession.onOpenChange}
        agent={editSession.editingAgent}
        loading={editSession.loading}
        onSave={handleSave}
      />

      {/* Agent Detail Dialog */}
      <FullScreenDialog
        open={detailDialogOpen}
        onOpenChange={(next) => {
          if (!next && executionDetailOpen) {
            setExecutionDetailOpen(false)
            return
          }
          setDetailDialogOpen(next)
        }}
      >
        <FullScreenDialogHeader
          icon={<Sparkles className="h-5 w-5" strokeWidth={1.75} />}
          iconBg="bg-muted-30 border border-border"
          iconColor="text-foreground"
          title={selectedAgent?.name || tAgent('detailTitle')}
          onClose={() => setDetailDialogOpen(false)}
          actions={
            <>
              <Button
                variant="outline"
                size="sm"
                className="text-error hover:text-error"
                onClick={() => {
                  if (!selectedAgent) return
                  void handleDelete(selectedAgent).then(() => {
                    // Close detail dialog if deletion completed and cleared selectedAgent
                  })
                }}
                aria-label={tCommon('delete')}
                title={tCommon('delete')}
              >
                <Trash2 className="h-4 w-4 sm:mr-1.5" />
                <span className="hidden sm:inline">{tCommon('delete')}</span>
              </Button>
              <Button variant="outline" size="sm" onClick={() => selectedAgent && handleEditFromDetail(selectedAgent)}>
                <Edit className="h-4 w-4 mr-1.5" />
                {tAgent('detail.edit')}
              </Button>
              <Button size="sm" onClick={() => selectedAgent && handleExecute(selectedAgent)} disabled={selectedAgent?.status === 'Executing'}>
                <Play className="h-4 w-4 mr-1.5" />
                {tAgent('detail.execute')}
              </Button>
            </>
          }
        />
        <FullScreenDialogContent>
          <FullScreenDialogMain className="flex min-h-0 flex-col overflow-hidden">
            {selectedAgent && (
              <AgentDetailPanel
                agent={selectedAgent}
                onEdit={handleEditFromDetail}
                onExecute={handleExecute}
                onViewExecutionDetail={handleViewExecutionDetail}
                onRefresh={loadItems}
                inlineMode
              />
            )}
          </FullScreenDialogMain>
        </FullScreenDialogContent>
      </FullScreenDialog>

      {/* Execution Detail Dialog */}
      <ExecutionDetailDialog
        open={executionDetailOpen}
        onOpenChange={setExecutionDetailOpen}
        agentId={detailAgentId}
        executionId={detailExecutionId}
      />
    </PageLayout>
  )
}

// Export as default for the route
export default AgentsPage
