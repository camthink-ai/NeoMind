import { useEffect, useState } from "react"
import { useTranslation } from "react-i18next"
import { Globe, RefreshCw, Upload } from "lucide-react"
import { useStore } from "@/store"
import { useToast } from "@/hooks/use-toast"
import { cn } from "@/lib/utils"
import { Button } from "@/components/ui/button"
import { SearchInput } from "@/components/shared"
import {
  ExtensionDetailsDialog,
  ExtensionGrid,
  ExtensionUploadDialog,
  MarketplaceDialog,
} from "@/components/extensions"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"
import { dynamicRegistry } from "@/components/dashboard/registry/DynamicRegistry"
import type { Extension } from "@/types"

export function ExtensionsSettingsTab() {
  const { t } = useTranslation(["extensions", "common"])
  const { toast } = useToast()

  const extensions = useStore((state) => state.extensions)
  const extensionsLoading = useStore((state) => state.extensionsLoading)
  const fetchExtensions = useStore((state) => state.fetchExtensions)
  const unregisterExtension = useStore((state) => state.unregisterExtension)
  const reloadExtension = useStore((state) => state.reloadExtension)

  const [selectedExtensionId, setSelectedExtensionId] = useState<string | null>(null)
  // Derive live extension from store so toggles inside Details stay fresh.
  const selectedExtension = selectedExtensionId
    ? extensions.find((e) => e.id === selectedExtensionId) ?? null
    : null
  const [detailsDialogOpen, setDetailsDialogOpen] = useState(false)
  const [uploadDialogOpen, setUploadDialogOpen] = useState(false)
  const [marketplaceDialogOpen, setMarketplaceDialogOpen] = useState(false)
  const [searchQuery, setSearchQuery] = useState("")

  const [reloadConfirmOpen, setReloadConfirmOpen] = useState(false)
  const [uninstallConfirmOpen, setUninstallConfirmOpen] = useState(false)
  const [pendingActionExtension, setPendingActionExtension] = useState<Extension | null>(null)

  useEffect(() => {
    fetchExtensions()
  }, [fetchExtensions])

  const handleUninstall = async (id: string): Promise<boolean> => {
    const ext = extensions.find((e) => e.id === id)
    if (!ext) return false
    setPendingActionExtension(ext)
    setUninstallConfirmOpen(true)
    return false
  }

  const confirmUninstall = async () => {
    if (!pendingActionExtension) return
    const id = pendingActionExtension.id

    const result = await unregisterExtension(id)
    if (result) {
      dynamicRegistry.unregisterExtension(id)
      window.dispatchEvent(new CustomEvent("extensions-changed"))
      toast({
        title: t("extensions:extensionUninstalled"),
      })
    } else {
      toast({
        title: t("extensions:actionFailed"),
        variant: "destructive",
      })
    }
    setUninstallConfirmOpen(false)
    setPendingActionExtension(null)
  }

  const handleConfigure = (id: string) => {
    const ext = extensions.find((e) => e.id === id)
    if (ext) {
      setSelectedExtensionId(id)
      setDetailsDialogOpen(true)
    }
  }

  const handleReload = async (id: string): Promise<boolean> => {
    const ext = extensions.find((e) => e.id === id)
    if (!ext) return false
    setPendingActionExtension(ext)
    setReloadConfirmOpen(true)
    return false
  }

  const confirmReload = async () => {
    if (!pendingActionExtension) return
    const id = pendingActionExtension.id

    const result = await reloadExtension(id)
    if (result) {
      toast({
        title: t("extensions:extensionReloaded", { defaultValue: "Extension reloaded successfully" }),
      })
    } else {
      toast({
        title: t("extensions:actionFailed"),
        variant: "destructive",
      })
    }
    setReloadConfirmOpen(false)
    setPendingActionExtension(null)
  }

  const handleUploadComplete = (_extensionId: string) => {
    window.dispatchEvent(new CustomEvent("extensions-changed"))
    fetchExtensions()
    toast({
      title: t("extensions:extensionUploaded"),
    })
  }

  const handleMarketplaceInstallComplete = (_extensionId: string) => {
    window.dispatchEvent(new CustomEvent("extensions-changed"))
    toast({
      title: t("extensions:extensionInstalled", { defaultValue: "Extension installed successfully" }),
    })
  }

  const searchPlaceholder = t("extensions:searchPlaceholder", {
    defaultValue: "Search extensions and commands...",
  })

  return (
    <>
      <div className="space-y-4">
        {/* Toolbar row: Search left, Refresh + Upload + Marketplace right */}
        <div className="flex flex-col gap-2.5 sm:flex-row sm:items-center sm:justify-between">
          <SearchInput
            value={searchQuery}
            onChange={setSearchQuery}
            placeholder={searchPlaceholder}
            aria-label={searchPlaceholder}
            className="w-full sm:max-w-xs"
          />
          <div className="flex shrink-0 items-center justify-end gap-2">
            <button
              type="button"
              onClick={() => fetchExtensions()}
              disabled={extensionsLoading}
              className="inline-flex h-8 w-8 items-center justify-center rounded-lg border border-border bg-card text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
              aria-label={t("common:refresh", { defaultValue: "Refresh" })}
              title={t("common:refresh", { defaultValue: "Refresh" })}
            >
              <RefreshCw className={cn("h-3.5 w-3.5", extensionsLoading && "animate-spin")} />
            </button>
            <Button
              variant="outline"
              size="sm"
              className="h-8"
              onClick={() => setUploadDialogOpen(true)}
            >
              <Upload className="mr-1.5 h-3.5 w-3.5" />
              {t("extensions:uploadExtension", { defaultValue: "Upload" })}
            </Button>
            <Button
              variant="default"
              size="sm"
              className="h-8"
              onClick={() => setMarketplaceDialogOpen(true)}
            >
              <Globe className="mr-1.5 h-3.5 w-3.5" />
              {t("extensions:marketplace", { defaultValue: "Marketplace" })}
            </Button>
          </div>
        </div>

        <ExtensionGrid
          extensions={extensions}
          loading={extensionsLoading}
          onUninstall={handleUninstall}
          onDetails={handleConfigure}
          onReload={handleReload}
          searchQuery={searchQuery}
          onSearchChange={setSearchQuery}
          onOpenMarketplace={() => setMarketplaceDialogOpen(true)}
          onOpenUpload={() => setUploadDialogOpen(true)}
        />
      </div>

      {/* Conditionally mount dialogs only when open so FullScreenDialog never
          leaves hidden [role="dialog"] nodes in #dialog-root. */}
      {detailsDialogOpen && selectedExtension && (
        <ExtensionDetailsDialog
          extension={selectedExtension}
          open={detailsDialogOpen}
          onOpenChange={(open) => {
            setDetailsDialogOpen(open)
            if (!open) setSelectedExtensionId(null)
          }}
        />
      )}

      {uploadDialogOpen && (
        <ExtensionUploadDialog
          open={uploadDialogOpen}
          onOpenChange={setUploadDialogOpen}
          onUploadComplete={handleUploadComplete}
        />
      )}

      {marketplaceDialogOpen && (
        <MarketplaceDialog
          open={marketplaceDialogOpen}
          onOpenChange={setMarketplaceDialogOpen}
          onInstallComplete={handleMarketplaceInstallComplete}
        />
      )}

      {/* Reload Confirmation Dialog */}
      <AlertDialog open={reloadConfirmOpen} onOpenChange={setReloadConfirmOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("extensions:confirmReload", { defaultValue: "Reload Extension" })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t("extensions:confirmReloadDescription", {
                name: pendingActionExtension?.name,
                defaultValue: `Are you sure you want to reload "${pendingActionExtension?.name}"? This will reload the extension from its source file.`,
              })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel onClick={() => setPendingActionExtension(null)}>
              {t("common:cancel", { defaultValue: "Cancel" })}
            </AlertDialogCancel>
            <AlertDialogAction onClick={confirmReload}>
              <RefreshCw className="mr-2 h-4 w-4" />
              {t("extensions:reload", { defaultValue: "Reload" })}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      {/* Uninstall Confirmation Dialog */}
      <AlertDialog open={uninstallConfirmOpen} onOpenChange={setUninstallConfirmOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("extensions:confirmUninstall", { defaultValue: "Completely Uninstall Extension" })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t("extensions:confirmUninstallDescription", {
                name: pendingActionExtension?.name,
                defaultValue: `Are you sure you want to completely uninstall "${pendingActionExtension?.name}"? This will remove ALL extension files including source code, and this action CANNOT be undone.`,
              })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel onClick={() => setPendingActionExtension(null)}>
              {t("common:cancel", { defaultValue: "Cancel" })}
            </AlertDialogCancel>
            <AlertDialogAction
              onClick={confirmUninstall}
              className="bg-destructive text-destructive-foreground hover:bg-destructive-hover"
            >
              {t("extensions:uninstall", { defaultValue: "Uninstall" })}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  )
}
