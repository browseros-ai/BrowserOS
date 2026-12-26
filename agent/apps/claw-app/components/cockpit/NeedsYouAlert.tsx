import type { LucideIcon } from 'lucide-react'
import type { ReactNode } from 'react'
import {
  Alert,
  AlertAction,
  AlertContent,
  AlertDescription,
  AlertTitle,
} from '@/components/motion/alert'
import { waitingLabel } from '@/screens/cockpit/cockpit.helpers'

interface NeedsYouAlertProps {
  icon: LucideIcon
  title: string
  requestedAt: number
  now: number
  /** The agent's own words, shown as a quote. */
  reason?: string
  /** What happens next, beside the actions. */
  hint: ReactNode
  /** The two actions, the one that helps first. */
  children: ReactNode
}

/** The amber card for one thing an agent waits on, whatever it is waiting for. */
export function NeedsYouAlert({
  icon: Icon,
  title,
  requestedAt,
  now,
  reason,
  hint,
  children,
}: NeedsYouAlertProps) {
  return (
    <Alert
      variant="warning"
      className="rounded-2xl px-5 py-5 md:px-6"
      contentClassName="gap-4 md:gap-[18px]"
    >
      <span
        aria-hidden
        className="grid size-11 shrink-0 place-items-center rounded-full border border-amber/40 bg-card text-amber-ink"
      >
        <Icon className="size-[22px]" strokeWidth={1.75} />
      </span>
      <AlertContent className="flex min-w-0 flex-col gap-2.5 space-y-0">
        <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
          <AlertTitle className="font-bold text-[19px] text-cyanotype-ink leading-snug tracking-[-0.015em]">
            {title}
          </AlertTitle>
          <span className="whitespace-nowrap font-semibold text-[13.5px] text-amber-ink">
            {waitingLabel(requestedAt, now)}
          </span>
        </div>
        {reason ? (
          <AlertDescription className="max-w-[64ch] text-[15px] text-ink-2">
            “{reason}”
          </AlertDescription>
        ) : null}
        <AlertAction className="gap-2.5 pt-0.5">
          {children}
          <span className="wrap-anywhere text-[13.5px] text-ink-3">{hint}</span>
        </AlertAction>
      </AlertContent>
    </Alert>
  )
}
