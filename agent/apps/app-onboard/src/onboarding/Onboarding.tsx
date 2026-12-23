/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { motion, useReducedMotion } from 'motion/react'
import { useEffect, useReducer, useRef, useState } from 'react'
import { useForm } from 'react-hook-form'
import { Form } from '@/components/ui/form'
import {
  BROWSEROS_ONBOARDING_API_VERSION,
  type BrowserOSImportStatus,
  type BrowserOSOnboardingState,
} from './browseros-onboarding-api'
import { createBrowserOSOnboardingBridge } from './browseros-onboarding-bridge'
import {
  cancelCombineFromClick,
  chooseAgainFromClick,
  combineDraftReducer,
  createInitialCombineDraft,
  initialWizardStepFor,
  resumeWizardOnCombineRun,
  retryCombineFromClick,
  startCombineFromClick,
  startSingleImportFromClick,
  visibleCombineState,
} from './combine-draft'
import { OnboardingShell } from './components/OnboardingShell'
import { type CombineMemory, rememberCombine } from './import-combine'
import { importSourceSelectionChangeFor } from './onboarding-v2.helpers'
import {
  type OnboardingFormValues,
  onboardingFormDefaults,
  onboardingFormResolver,
} from './onboarding-v2.schemas'
import type { ImportPhase, Step } from './onboarding-v2.types'
import { ImportStep } from './steps/ImportStep'
import { SetupAgentStep } from './steps/SetupAgentStep'
import { SetupStep } from './steps/SetupStep'
import { WelcomeStep } from './steps/WelcomeStep'

const TOTAL_STEPS = 3

const initialOnboardingState: BrowserOSOnboardingState = {
  apiVersion: BROWSEROS_ONBOARDING_API_VERSION,
  status: 'idle',
  sources: [],
}

function getSessionMemory(): CombineMemory | null {
  try {
    if (typeof window === 'undefined') return null
    return window.sessionStorage ?? null
  } catch {
    return null
  }
}

/** Maps Chromium importer status into the local three-step onboarding screen state. */
export function importPhaseFor(status: BrowserOSImportStatus): ImportPhase {
  if (status === 'importing') return 'importing'
  if (status === 'failed') return 'failed'
  if (status === 'succeeded') return 'imported'
  return 'picker'
}

/** Runs the standalone three-step BrowserOS onboarding flow. */
export function Onboarding() {
  const reduce = useReducedMotion()
  const form = useForm<OnboardingFormValues>({
    resolver: onboardingFormResolver,
    defaultValues: onboardingFormDefaults,
    mode: 'onChange',
  })

  const direction = useRef(1)
  const [bridge] = useState(() => createBrowserOSOnboardingBridge())
  const [onboardingState, setOnboardingState] =
    useState<BrowserOSOnboardingState>(initialOnboardingState)
  const [sessionMemory] = useState<CombineMemory | null>(() =>
    getSessionMemory(),
  )
  const [combineDraft, dispatchCombine] = useReducer(
    combineDraftReducer,
    sessionMemory,
    createInitialCombineDraft,
  )
  const [step, setStep] = useState<Step>(() =>
    initialWizardStepFor(combineDraft),
  )
  const didNotifyPageReady = useRef(false)
  const didResumeCombineRun = useRef(false)
  const visibleState = visibleCombineState(onboardingState, combineDraft)
  const importPhase = importPhaseFor(onboardingState.status)
  const isFinishing = Boolean(
    onboardingState.setupState && onboardingState.setupState !== 'idle',
  )

  function goTo(next: Step) {
    direction.current = next >= step ? 1 : -1
    setStep(next)
  }

  useEffect(() => {
    // Install first: pageReady may synchronously restore an in-flight setup
    // after reload. Receiving it only renders state; it never sends COMPLETE.
    const cleanup = bridge.registerReceiver(setOnboardingState)
    if (!didNotifyPageReady.current) {
      didNotifyPageReady.current = true
      bridge.pageReady()
    }
    return cleanup
  }, [bridge])

  useEffect(() => {
    rememberCombine(
      sessionMemory,
      combineDraft.active ? combineDraft.selection : null,
    )
  }, [sessionMemory, combineDraft.active, combineDraft.selection])

  useEffect(() => {
    didResumeCombineRun.current = resumeWizardOnCombineRun(
      onboardingState,
      step,
      didResumeCombineRun.current,
      dispatchCombine,
      setStep,
    )
  }, [onboardingState, step])

  // Sync the picker form to whatever profiles the native side reports. This is a
  // subscription to an external source (the chrome.send bridge), so it stays an
  // effect rather than derived render state.
  useEffect(() => {
    const currentSourceId = form.getValues('selectedSourceId')
    const selectionChange = importSourceSelectionChangeFor(
      onboardingState.sources,
      currentSourceId,
    )
    if (!selectionChange) return
    if (selectionChange.selectedSourceId !== currentSourceId) {
      form.setValue('selectedSourceId', selectionChange.selectedSourceId, {
        shouldValidate: true,
      })
    }
    if (selectionChange.selectedItems.length === 0) {
      if (form.getValues('selectedItems').length > 0) {
        form.setValue('selectedItems', [], { shouldValidate: true })
      }
      return
    }
    form.setValue('selectedItems', selectionChange.selectedItems, {
      shouldValidate: true,
    })
  }, [form, onboardingState.sources])

  function startImport() {
    startSingleImportFromClick(
      onboardingState,
      combineDraft,
      form.getValues('selectedSourceId'),
      form.getValues('selectedItems'),
      bridge,
    )
  }

  // The bridge publishes preparing before sending the finish request and
  // suppresses repeated exits. Chromium alone decides when it is safe to leave.
  function finishOnboarding() {
    bridge.complete()
  }

  return (
    <Form {...form}>
      <OnboardingShell
        step={step}
        totalSteps={TOTAL_STEPS}
        showProgress={!isFinishing}
      >
        {isFinishing ? (
          <SetupStep
            failed={onboardingState.setupState === 'failed'}
            onRetry={() => bridge.retrySetup()}
          />
        ) : (
          <>
            {/* Re-mounts on each step (keyed) and plays a directional slide-in.
            No exit animation, so the flow can never stall waiting on one. */}
            <motion.div
              key={step}
              initial={
                reduce
                  ? false
                  : { x: direction.current >= 0 ? 40 : -40, opacity: 0 }
              }
              animate={{ x: 0, opacity: 1 }}
              transition={{
                type: 'spring',
                stiffness: 300,
                damping: 30,
                opacity: { duration: 0.2 },
              }}
            >
              {step === 0 && (
                <WelcomeStep
                  onPrimary={() => goTo(1)}
                  onSkip={finishOnboarding}
                />
              )}
              {step === 1 && (
                <ImportStep
                  phase={importPhase}
                  state={visibleState}
                  form={form}
                  onImport={startImport}
                  onRefresh={() => bridge.refreshSources()}
                  onContinue={() => goTo(2)}
                  combine={{
                    draft: combineDraft,
                    onEnter: (preselect) =>
                      dispatchCombine({
                        type: 'enter',
                        preselect,
                        state: onboardingState,
                      }),
                    onLeave: () =>
                      dispatchCombine({
                        type: 'leave',
                        state: onboardingState,
                      }),
                    onToggleSource: (sourceId) =>
                      dispatchCombine({ type: 'toggleSource', sourceId }),
                    onToggleItem: (item, limits) =>
                      dispatchCombine({ type: 'toggleItem', item, limits }),
                    onStart: (options) =>
                      startCombineFromClick(
                        visibleState,
                        combineDraft,
                        bridge,
                        dispatchCombine,
                        options,
                      ),
                    onRetry: () =>
                      retryCombineFromClick(
                        visibleState,
                        bridge,
                        dispatchCombine,
                      ),
                    onCancel: () =>
                      cancelCombineFromClick(
                        visibleState,
                        bridge,
                        dispatchCombine,
                      ),
                    onChooseAgain: () =>
                      chooseAgainFromClick(visibleState, bridge),
                  }}
                />
              )}
              {step === 2 && <SetupAgentStep onSetup={finishOnboarding} />}
            </motion.div>
          </>
        )}
      </OnboardingShell>
    </Form>
  )
}
