/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { useQueryClient } from '@tanstack/react-query'
import { ExternalLink } from 'lucide-react'
import { type FormEvent, useEffect, useId, useRef, useState } from 'react'
import { Button } from '@/components/motion/button/base'
import { StatefulButton } from '@/components/motion/button/stateful'
import { cn } from '@/lib/utils'
import {
  storeConnectors,
  useConnectors,
  useSaveConnectorsKey,
} from '@/modules/api/connectors.hooks'
import { toastSuccess } from '@/modules/toast/toast'
import {
  connectorErrorCode,
  differentProjectLine,
  isLoginKey,
  saveKeyFailure,
} from './connectors.helpers'

/** https://docs.composio.dev/reference/authenticating-to-composio */
const KEY_PAGE_URL =
  'https://dashboard.composio.dev/~/project/settings/api-keys'

/** A ref for the control that should have focus as soon as it appears. */
export function focusOnMount(node: HTMLElement | null) {
  node?.focus()
}

interface KeyFormProps {
  providerName: string
  /** Shown in place of a failure before the first try, such as a saved key that was refused. */
  notice?: string
  /** For a form the person just opened; the first-use card leaves focus alone. */
  focusField?: boolean
  onSaved?: () => void
  onCancel?: () => void
}

/**
 * The one field the provider key is typed into. The field is uncontrolled on
 * purpose: the key stays in the input element, where it is masked and left out
 * of session capture, and is read only as it is sent. React state, the DOM's
 * `value` attribute and the query client never hold it, and it goes away with
 * the form.
 */
export function KeyForm({
  providerName,
  notice,
  focusField = false,
  onSaved,
  onCancel,
}: KeyFormProps) {
  const queryClient = useQueryClient()
  const id = useId()
  const field = useRef<HTMLInputElement>(null)
  const [mistake, setMistake] = useState<string | null>(null)

  const readKey = () => field.current?.value.trim() ?? ''
  const clearField = () => {
    if (field.current) field.current.value = ''
  }

  const save = useSaveConnectorsKey({
    onSuccess: async (overview) => {
      await storeConnectors(queryClient, overview)
      toastSuccess(
        'Key saved',
        `Connectors run through ${overview.providerName}.`,
      )
      onSaved?.()
    },
    onError: (error) => {
      const code = connectorErrorCode(error)
      // A refused key has to be pasted again; any other failure keeps the paste for a retry.
      if (code === 'key_rejected') clearField()
      if (code === 'request_open') {
        void queryClient.invalidateQueries({ queryKey: useConnectors.getKey() })
      }
    },
  })

  // Focus is the DOM's, not React's: the form opens from a button that is now gone.
  useEffect(() => {
    if (focusField) field.current?.focus()
  }, [focusField])

  const otherProject = connectorErrorCode(save.error) === 'different_project'
  const failure =
    mistake ??
    (save.error && !otherProject
      ? saveKeyFailure(save.error, providerName)
      : save.isIdle
        ? (notice ?? null)
        : null)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (save.isPending || otherProject) return
    const key = readKey()
    if (!key || isLoginKey(key)) {
      save.reset()
      setMistake(
        key
          ? 'That’s your login key. Neo needs the project key, which starts with ak_.'
          : `Paste your ${providerName} project key.`,
      )
      clearField()
      field.current?.focus()
      return
    }
    setMistake(null)
    save.mutate({ readKey })
  }

  return (
    <form onSubmit={submit} className="flex max-w-[560px] flex-col gap-4">
      <div className="flex flex-col gap-1.5">
        <label
          htmlFor={id}
          className="font-semibold text-[14px] text-cyanotype-ink"
        >
          {providerName} project key
        </label>
        <input
          ref={field}
          id={id}
          type="password"
          autoComplete="off"
          spellCheck={false}
          // The key that was checked is the key that is kept, so it can't change meanwhile.
          readOnly={save.isPending || otherProject}
          aria-invalid={failure ? true : undefined}
          aria-describedby={`${id}-hint${failure ? ` ${id}-failure` : ''}`}
          className={cn(
            'ph-no-capture h-11 w-full rounded-lg border bg-card px-3.5 font-mono text-[14.5px] text-cyanotype-ink outline-none read-only:opacity-60 focus-visible:border-primary focus-visible:ring-3 focus-visible:ring-primary/20',
            failure ? 'border-destructive' : 'border-border-strong',
          )}
        />
        {failure ? (
          <p
            id={`${id}-failure`}
            role="alert"
            className="text-[13.5px] text-red-ink"
          >
            {failure}
          </p>
        ) : null}
        <p id={`${id}-hint`} className="text-[13.5px] text-ink-3">
          In {providerName}: Settings, Project Settings, API Keys. It starts
          with ak_.
        </p>
      </div>
      <p className="text-[13.5px] text-ink-2">
        What your agents search for, send and receive in these apps passes
        through {providerName}.
      </p>
      {otherProject ? (
        <div className="flex flex-col gap-3 rounded-lg border border-amber/40 bg-amber-tint px-4 py-3.5">
          <p role="alert" className="text-[14px] text-amber-ink">
            {differentProjectLine(save.error)}
          </p>
          <div className="flex flex-wrap gap-2">
            {/* Focus lands on the way back, so a second Enter never replaces the project. */}
            <Button
              ref={focusOnMount}
              variant="secondary"
              onClick={() => {
                save.reset()
                clearField()
                field.current?.focus()
              }}
              className="font-semibold"
            >
              Paste another key
            </Button>
            <Button
              onClick={() => save.mutate({ readKey, replaceProject: true })}
              className="font-semibold"
            >
              Use this key anyway
            </Button>
          </div>
        </div>
      ) : (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <StatefulButton
            type="submit"
            state={save.isPending ? 'loading' : 'idle'}
            loadingText="Checking"
            className="font-semibold"
          >
            Save
          </StatefulButton>
          {onCancel ? (
            <Button
              variant="ghost"
              disabled={save.isPending}
              onClick={onCancel}
              className="font-semibold"
            >
              Cancel
            </Button>
          ) : null}
          <a
            href={KEY_PAGE_URL}
            target="_blank"
            rel="noreferrer"
            className="inline-flex items-center gap-1.5 rounded-sm font-semibold text-[13.5px] text-accent-ink outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring"
          >
            Where is my key?
            <ExternalLink aria-hidden className="size-3.5" />
          </a>
        </div>
      )}
    </form>
  )
}
