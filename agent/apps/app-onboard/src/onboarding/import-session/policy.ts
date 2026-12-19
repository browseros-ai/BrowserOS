/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Product-specific policy presets for the shared onboarding import session.
 * Uses a private lookup table behind `policyForProduct` so each app imports
 * only the single helper without triggering unused-export warnings for the
 * other product's configuration.
 */

export type DestinationPolicy = 'exactly-one-current' | 'at-most-one-current'

export type WindowsLoginPolicy =
  | 'hide-all'
  | 'hide-cookies-allow-passwords-with-item-outcomes'

export interface OnboardingSessionPolicy {
  readonly destinationPolicy: DestinationPolicy
  readonly windowsLoginPolicy: WindowsLoginPolicy
  /** Delay before auto-continuing after a 1-entry in-session `succeeded` import; null disables auto-continue. */
  readonly autoContinueDelayMs: number | null
}

export type OnboardingProduct = 'app-onboard' | 'claw-onboard'

const PRODUCT_POLICIES: Readonly<
  Record<OnboardingProduct, OnboardingSessionPolicy>
> = {
  'app-onboard': {
    destinationPolicy: 'at-most-one-current',
    windowsLoginPolicy: 'hide-cookies-allow-passwords-with-item-outcomes',
    autoContinueDelayMs: null,
  },
  'claw-onboard': {
    destinationPolicy: 'exactly-one-current',
    windowsLoginPolicy: 'hide-all',
    autoContinueDelayMs: 1500,
  },
}

export function policyForProduct(
  product: OnboardingProduct,
): OnboardingSessionPolicy {
  return PRODUCT_POLICIES[product]
}
