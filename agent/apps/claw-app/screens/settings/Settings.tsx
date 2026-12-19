/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { useQueryClient } from '@tanstack/react-query'
import { BellRing, Monitor, Moon, Sun } from 'lucide-react'
import { useState } from 'react'
import { Page } from '@/components/layout/Page'
import { PageHeader } from '@/components/layout/PageHeader'
import { Button } from '@/components/motion/button/base'
import { Switch } from '@/components/motion/switch'
import { Tabs, TabsList, TabsTrigger } from '@/components/motion/tabs'
import { useTheme } from '@/components/theme-provider'
import { normalizeTheme } from '@/lib/theme/theme-storage'
import { cn } from '@/lib/utils'
import { AnalyticsEvent, track } from '@/modules/analytics/events'
import {
  useAgentSettings,
  useUpdateAgentSettings,
} from '@/modules/api/agent-settings.hooks'
import { useNotificationPermission } from '@/modules/attention/attention.hooks'
import { showTestNotification } from '@/modules/attention/attention-alerts'
import { toastApiError } from '@/modules/toast/toast'
import { DeveloperSettings } from './DeveloperSettings'
import { HelpSettings } from './HelpSettings'
import { PlanLinkRow } from './PlanLinkRow'
import { PrivacySettings } from './PrivacySettings'
import { StorageSettings } from './StorageSettings'
import { SettingRow, SettingsSection } from './settings.components'

const HUMAN_HELP_ID = 'human-help'
const CLEANUP_TIP_ID = 'task-cleanup-tip'
const WORKING_OVERLAY_ID = 'working-overlay'
const THEME_ID = 'theme'

/** Every setting in one place, each in plain words. */
export function Settings() {
  return (
    <Page>
      <PageHeader title="Settings" />
      <PlanLinkRow />
      <AgentSwitches />
      <Appearance />
      <StorageSettings />
      <PrivacySettings />
      <HelpSettings />
      <DeveloperSettings />
    </Page>
  )
}

// ---------------------------------------------------------------------------

/** Server-owned switches that change what agents are told while they work. */
function AgentSwitches() {
  const settings = useAgentSettings()
  const updateSettings = useUpdateAgentSettings()
  const queryClient = useQueryClient()

  const handleHumanHelpChange = (humanHelpEnabled: boolean) => {
    updateSettings.mutate(
      { humanHelpEnabled },
      {
        onSuccess: (saved) => {
          queryClient.setQueryData(useAgentSettings.getKey(), saved)
          track(AnalyticsEvent.HumanHelpToggled, {
            enabled: saved.humanHelpEnabled,
          })
        },
      },
    )
  }

  const handleCleanupTipChange = (taskCleanupTipEnabled: boolean) => {
    updateSettings.mutate(
      { taskCleanupTipEnabled },
      {
        onSuccess: (saved) => {
          queryClient.setQueryData(useAgentSettings.getKey(), saved)
        },
      },
    )
  }

  const handleWorkingOverlayChange = (workingOverlayEnabled: boolean) => {
    updateSettings.mutate(
      { workingOverlayEnabled },
      {
        onSuccess: (saved) => {
          queryClient.setQueryData(useAgentSettings.getKey(), saved)
        },
      },
    )
  }

  if (settings.isError) {
    return (
      <SettingsSection title="While your AI works">
        <p role="alert" className="px-5 py-4 text-[14.5px] text-ink-2">
          Couldn’t load these settings. Check that BrowserOS is running, then
          open this page again.
        </p>
      </SettingsSection>
    )
  }

  const busy = !settings.data || updateSettings.isPending

  return (
    <SettingsSection title="While your AI works">
      <SettingRow
        id={HUMAN_HELP_ID}
        title="Ask me when it gets stuck"
        description="If an agent needs you to sign in, type a code or solve a captcha, it waits and you get a notification. When this is off, agents ask you in their own app instead."
        control={
          <Switch
            ariaLabel="Ask me when it gets stuck"
            ariaDescribedBy={`${HUMAN_HELP_ID}-description`}
            // The server's default (on) until it answers, so the switch
            // does not flip on load unless the user turned it off.
            checked={settings.data?.humanHelpEnabled ?? true}
            onCheckedChange={handleHumanHelpChange}
            disabled={busy}
          />
        }
      >
        {(settings.data?.humanHelpEnabled ?? true) ? (
          <NotificationCheck />
        ) : null}
      </SettingRow>
      <SettingRow
        id={CLEANUP_TIP_ID}
        title="Tidy up when a task finishes"
        description="Your AI agents close the pages they opened once they’re done."
        control={
          <Switch
            ariaLabel="Tidy up when a task finishes"
            ariaDescribedBy={`${CLEANUP_TIP_ID}-description`}
            checked={settings.data?.taskCleanupTipEnabled ?? true}
            onCheckedChange={handleCleanupTipChange}
            disabled={busy}
          />
        }
      />
      <SettingRow
        id={WORKING_OVERLAY_ID}
        title="Show when neo is working on a page"
        description="The page neo is using lights up and holds your clicks and typing, so you don’t bump into each other. Take over on the page whenever you need it."
        control={
          <Switch
            ariaLabel="Show when neo is working on a page"
            ariaDescribedBy={`${WORKING_OVERLAY_ID}-description`}
            checked={settings.data?.workingOverlayEnabled ?? true}
            onCheckedChange={handleWorkingOverlayChange}
            disabled={busy}
          />
        }
      >
        {updateSettings.isError ? (
          <p role="alert" className="text-[13.5px] text-red-ink">
            Couldn’t save that setting. Try again.
          </p>
        ) : null}
      </SettingRow>
    </SettingsSection>
  )
}

function NotificationCheck() {
  const permission = useNotificationPermission()
  const [state, setState] = useState<'idle' | 'sending' | 'requested'>('idle')

  async function sendTest() {
    setState('sending')
    try {
      await showTestNotification()
      setState('requested')
    } catch (error) {
      setState('idle')
      toastApiError('Couldn’t show a notification', error)
    } finally {
      void permission.refetch()
    }
  }

  let feedback = ''
  if (permission.data === 'denied') {
    feedback = 'Your browser is blocking notifications for this extension.'
  } else if (permission.data === 'unavailable') {
    feedback = 'Notifications are unavailable in this browser.'
  } else if (state === 'requested') {
    feedback =
      'Test notification requested. If you didn’t see it, check your system notification settings for BrowserOS neo and any active Focus mode.'
  }

  return (
    <div className="flex flex-col items-start gap-2">
      <Button
        variant="secondary"
        size="sm"
        disabled={state === 'sending' || permission.data === 'unavailable'}
        onClick={sendTest}
        className="font-semibold"
      >
        <BellRing aria-hidden className="size-4" />
        Send a test notification
      </Button>
      <p
        role="status"
        className={cn(
          'text-[13.5px] empty:sr-only',
          permission.data === 'denied' ? 'text-amber-ink' : 'text-ink-2',
        )}
      >
        {feedback}
      </p>
    </div>
  )
}

const THEME_OPTIONS = [
  { value: 'light', label: 'Light', Icon: Sun },
  { value: 'dark', label: 'Dark', Icon: Moon },
  { value: 'system', label: 'Match browser', Icon: Monitor },
] as const

/** Light, dark, or whatever BrowserOS itself is set to. */
function Appearance() {
  const { theme, setTheme } = useTheme()
  return (
    <SettingsSection title="Appearance">
      <SettingRow
        id={THEME_ID}
        title="Theme"
        description="Match browser follows your BrowserOS appearance setting."
        control={
          <Tabs
            variant="segment"
            value={theme}
            onValueChange={(value) => setTheme(normalizeTheme(value))}
          >
            <TabsList
              aria-label="Theme"
              aria-describedby={`${THEME_ID}-description`}
              className="border border-border-2"
            >
              {THEME_OPTIONS.map(({ value, label, Icon }) => (
                <TabsTrigger
                  key={value}
                  value={value}
                  icon={<Icon className="size-4" />}
                  className="font-semibold text-[13.5px]"
                >
                  {label}
                </TabsTrigger>
              ))}
            </TabsList>
          </Tabs>
        }
      />
    </SettingsSection>
  )
}
