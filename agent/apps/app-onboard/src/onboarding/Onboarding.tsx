/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { motion, useReducedMotion } from 'motion/react'
import { useRef, useState, useSyncExternalStore } from 'react'
import { OnboardingShell } from './components/OnboardingShell'
import { createWebUIOnboardingPorts } from './import-session/adapters-webui'
import type { OnboardingView } from './import-session/model'
import { policyForProduct } from './import-session/policy'
import { createOnboardingSession } from './import-session/session'
import type { Step } from './onboarding-v2.types'
import { ImportStep } from './steps/ImportStep'
import { SetupAgentStep } from './steps/SetupAgentStep'
import { SetupStep } from './steps/SetupStep'
import { WelcomeStep } from './steps/WelcomeStep'

const TOTAL_STEPS = 3

/** Bypasses Welcome when reloading onto a live or terminal import session. */
export function effectiveOnboardingStep(
  step: Step,
  resumeRoute: OnboardingView['resumeRoute'],
): Step {
  if (step === 0 && resumeRoute === 'import') return 1
  return step
}

/** Runs the standalone three-step BrowserOS onboarding flow. */
export function Onboarding() {
  const reduce = useReducedMotion()
  const [step, setStep] = useState<Step>(0)
  const direction = useRef(1)
  const [session] = useState(() =>
    createOnboardingSession(
      createWebUIOnboardingPorts(),
      policyForProduct('app-onboard'),
    ),
  )
  const view = useSyncExternalStore(
    session.subscribe,
    session.getView,
    session.getView,
  )
  const activeStep = effectiveOnboardingStep(step, view.resumeRoute)

  function goTo(next: Step) {
    direction.current = next >= activeStep ? 1 : -1
    setStep(next)
  }

  // The session publishes preparing before sending COMPLETE and suppresses
  // repeated exits. Chromium alone decides when it is safe to leave.
  function finishOnboarding() {
    session.dispatch({ type: 'complete' })
  }

  return (
    <OnboardingShell
      step={activeStep}
      totalSteps={TOTAL_STEPS}
      showProgress={!view.setup.active}
    >
      {view.setup.active ? (
        <SetupStep
          failed={view.setup.failed}
          onRetry={() => session.dispatch({ type: 'retrySetup' })}
        />
      ) : (
        /* Re-mounts on each step (keyed) and plays a directional slide-in.
        No exit animation, so the flow can never stall waiting on one. */
        <motion.div
          key={activeStep}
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
          {activeStep === 0 && (
            <WelcomeStep onPrimary={() => goTo(1)} onSkip={finishOnboarding} />
          )}
          {activeStep === 1 && (
            <ImportStep
              view={view}
              onIntent={(intent) => session.dispatch(intent)}
              onContinue={() => goTo(2)}
            />
          )}
          {activeStep === 2 && <SetupAgentStep onSetup={finishOnboarding} />}
        </motion.div>
      )}
    </OnboardingShell>
  )
}
