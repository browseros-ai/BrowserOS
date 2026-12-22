import {
  PASSWORD_IMPORT_GUIDE,
  PASSWORD_MANAGER_SETTINGS_URL,
} from '@browseros/shared/constants/password-import'
import { ArrowUpRight } from 'lucide-react'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'

interface PasswordImportGuideProps {
  open: boolean
  onOpenChange: (open: boolean) => void
}

/**
 * Opens the browser's built-in Password Manager settings in a new tab of the
 * current window so any CSV import lands in this browsing profile.
 */
export function openPasswordManagerSettings(): void {
  chrome.tabs.create({ url: PASSWORD_MANAGER_SETTINGS_URL })
}

/**
 * Manual step-by-step guide for bringing saved passwords from Chrome profiles
 * through the built-in Password Manager after onboarding.
 */
export const PasswordImportGuide = ({
  open,
  onOpenChange,
}: PasswordImportGuideProps) => {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="styled-scrollbar max-h-[85vh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="font-semibold text-xl">
            {PASSWORD_IMPORT_GUIDE.title}
          </DialogTitle>
          <DialogDescription>{PASSWORD_IMPORT_GUIDE.intro}</DialogDescription>
        </DialogHeader>

        <ol className="list-decimal space-y-2 pl-5 text-foreground text-sm leading-relaxed">
          {PASSWORD_IMPORT_GUIDE.steps.map((step) => (
            <li key={step}>{step}</li>
          ))}
        </ol>

        <ul className="list-disc space-y-1.5 border-border/60 border-t pt-4 pl-5 text-muted-foreground text-xs leading-relaxed">
          {PASSWORD_IMPORT_GUIDE.notes.map((note) => (
            <li key={note}>{note}</li>
          ))}
        </ul>

        <DialogFooter>
          <Button type="button" onClick={openPasswordManagerSettings}>
            {PASSWORD_IMPORT_GUIDE.action}
            <ArrowUpRight aria-hidden="true" className="size-4" />
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
