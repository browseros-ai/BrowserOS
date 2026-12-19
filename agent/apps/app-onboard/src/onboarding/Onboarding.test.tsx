import { describe, expect, it } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { effectiveOnboardingStep, Onboarding } from './Onboarding'

describe('effectiveOnboardingStep', () => {
  it('jumps from Welcome straight to Import when reloading onto an import run', () => {
    expect(effectiveOnboardingStep(0, 'import')).toBe(1)
  })

  it('keeps Welcome when resumeRoute is start or setup', () => {
    expect(effectiveOnboardingStep(0, 'start')).toBe(0)
    expect(effectiveOnboardingStep(0, 'setup')).toBe(0)
  })

  it('preserves user progression on steps 1 and 2 regardless of resumeRoute', () => {
    expect(effectiveOnboardingStep(1, 'start')).toBe(1)
    expect(effectiveOnboardingStep(1, 'import')).toBe(1)
    expect(effectiveOnboardingStep(2, 'import')).toBe(2)
    expect(effectiveOnboardingStep(2, 'start')).toBe(2)
  })
})

describe('Onboarding SSR', () => {
  it('renders cleanly on the server without touching browser globals', () => {
    const html = renderToStaticMarkup(<Onboarding />)
    expect(html).toContain('Welcome to')
    expect(html).toContain('Get started')
  })
})
