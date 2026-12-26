import { useQueryClient } from '@tanstack/react-query'
import { Cable } from 'lucide-react'
import { useHref } from 'react-router'
import { Button, ButtonLink } from '@/components/motion/button/base'
import {
  storeConnectors,
  useCancelConnectorRequest,
  useConnectors,
} from '@/modules/api/connectors.hooks'
import type { OpenConnectAsk } from '@/modules/attention/attention.helpers'
import { toastApiError } from '@/modules/toast/toast'
import { NeedsYouAlert } from './NeedsYouAlert'

/**
 * An agent's ask to connect an account. It is answered on the Connectors page;
 * declining it here ends the ask and leaves the agent's task running.
 */
export function ConnectAskAlert({
  ask,
  now,
}: {
  ask: OpenConnectAsk
  now: number
}) {
  const queryClient = useQueryClient()
  const decline = useCancelConnectorRequest({
    onSuccess: (overview) => storeConnectors(queryClient, overview),
    onError: (error) => {
      toastApiError('Could not decline the request', error)
      // It may have ended meanwhile, and then the card should go.
      void queryClient.invalidateQueries({ queryKey: useConnectors.getKey() })
    },
  })
  const href = useHref({
    pathname: '/connectors',
    search: `?request=${encodeURIComponent(ask.requestId)}`,
  })

  return (
    <NeedsYouAlert
      icon={Cable}
      title={ask.title}
      requestedAt={ask.requestedAt}
      now={now}
      reason={ask.reason}
      hint={`Connect it there as “${ask.label}”. You choose the account and what agents may do.`}
    >
      <ButtonLink
        href={href}
        data-open-connectors={ask.requestId}
        className="font-semibold"
      >
        Open Connectors
      </ButtonLink>
      <Button
        variant="ghost"
        data-decline-connect={ask.requestId}
        onClick={() => decline.mutate({ id: ask.requestId })}
        disabled={decline.isPending}
        className="font-semibold"
      >
        Not now
      </Button>
    </NeedsYouAlert>
  )
}
