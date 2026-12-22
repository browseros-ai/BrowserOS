import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  mock,
} from 'bun:test'
import {
  PASSWORD_IMPORT_GUIDE,
  PASSWORD_MANAGER_SETTINGS_URL,
} from '@browseros/shared/constants/password-import'
import {
  type ComponentProps,
  createElement,
  type FC,
  type ReactNode,
} from 'react'
import { renderToStaticMarkup } from 'react-dom/server'

interface CapturedButton {
  label: string
  onClick?: () => void
}

let capturedButtons: CapturedButton[] = []
let storedDismissedAt: number[] = []

function textFromNode(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node)
  if (Array.isArray(node)) return node.map(textFromNode).join('')
  if (node && typeof node === 'object' && 'props' in node) {
    const props = (node as { props?: { children?: ReactNode } }).props
    return textFromNode(props?.children)
  }
  return ''
}

type MockButtonProps = ComponentProps<'button'> & {
  variant?: string
  size?: string
}

mock.module('@/components/ui/button', () => ({
  Button: ({
    children,
    variant: _variant,
    size: _size,
    onClick,
    ...props
  }: MockButtonProps) => {
    capturedButtons.push({
      label: textFromNode(children).trim(),
      onClick: onClick
        ? () => onClick({} as Parameters<NonNullable<typeof onClick>>[0])
        : undefined,
    })
    return createElement('button', { type: 'button', ...props }, children)
  },
}))

mock.module('@/components/ui/dialog', () => ({
  Dialog: ({ open, children }: { open?: boolean; children?: ReactNode }) =>
    open ? createElement('div', { role: 'dialog' }, children) : null,
  DialogContent: ({ children }: { children?: ReactNode }) =>
    createElement('div', { 'data-slot': 'dialog-content' }, children),
  DialogHeader: ({ children }: { children?: ReactNode }) =>
    createElement('div', { 'data-slot': 'dialog-header' }, children),
  DialogFooter: ({ children }: { children?: ReactNode }) =>
    createElement('div', { 'data-slot': 'dialog-footer' }, children),
  DialogTitle: ({ children }: { children?: ReactNode }) =>
    createElement('h2', null, children),
  DialogDescription: ({ children }: { children?: ReactNode }) =>
    createElement('p', null, children),
}))

mock.module('@/lib/onboarding/onboardingStorage', () => ({
  importHintDismissedAtStorage: {
    getValue: async () => null,
    setValue: async (value: number) => {
      storedDismissedAt.push(value)
    },
  },
}))

const chromeDescriptor = Object.getOwnPropertyDescriptor(globalThis, 'chrome')

let ImportDataHint: FC
let PasswordImportGuide: FC<{
  open: boolean
  onOpenChange: (open: boolean) => void
}>
let openPasswordManagerSettings: () => void

beforeAll(async () => {
  const hintModule = await import('./ImportDataHint')
  const guideModule = await import('./PasswordImportGuide')
  ImportDataHint = hintModule.ImportDataHint
  PasswordImportGuide = guideModule.PasswordImportGuide
  openPasswordManagerSettings = guideModule.openPasswordManagerSettings
})

beforeEach(() => {
  capturedButtons = []
  storedDismissedAt = []
})

afterEach(() => {
  if (chromeDescriptor) {
    Object.defineProperty(globalThis, 'chrome', chromeDescriptor)
  } else {
    Reflect.deleteProperty(globalThis, 'chrome')
  }
})

function stubTabsCreate() {
  const created: Array<{ url?: string }> = []
  Object.defineProperty(globalThis, 'chrome', {
    configurable: true,
    writable: true,
    value: {
      tabs: {
        create: (props: { url?: string }) => {
          created.push(props)
        },
      },
    },
  })
  return created
}

function decodeHtmlText(html: string): string {
  return html
    .replace(/<[^>]+>/g, ' ')
    .replace(/&#x27;/g, "'")
    .replace(/&quot;/g, '"')
    .replace(/&amp;/g, '&')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
}

describe('ImportDataHint and PasswordImportGuide (P1, P2)', () => {
  it('renders the existing Import Settings card alongside the Password Manager block and warning', () => {
    const html = renderToStaticMarkup(createElement(ImportDataHint))

    expect(html).toContain('Import your data')
    expect(html).toContain(
      'Bring bookmarks, history, and passwords from Chrome.',
    )
    expect(html).toContain('Open Import Settings')
    expect(html).toContain('Passwords from more than one Chrome profile?')
    expect(html).toContain('Use Password Manager')
    expect(html).toContain(
      'Import Settings replaces a password already saved here without asking.',
    )
    // Guide starts closed until the user clicks "Use Password Manager".
    expect(html).not.toContain(PASSWORD_IMPORT_GUIDE.title)
  })

  it('keeps the existing Open Import Settings button wired to chrome://settings/importData', () => {
    const created = stubTabsCreate()
    renderToStaticMarkup(createElement(ImportDataHint))

    const importButton = capturedButtons.find(
      (button) => button.label === 'Open Import Settings',
    )
    expect(importButton).toBeDefined()
    importButton?.onClick?.()

    expect(created).toEqual([{ url: 'chrome://settings/importData' }])
    expect(storedDismissedAt).toHaveLength(1)
  })

  it('opens chrome://password-manager/settings with no query parameters', () => {
    const created = stubTabsCreate()

    openPasswordManagerSettings()

    expect(created).toEqual([{ url: PASSWORD_MANAGER_SETTINGS_URL }])
    expect(created[0]?.url).toBe('chrome://password-manager/settings')
    expect(created[0]?.url).not.toContain('?')
  })

  it('renders the Password Manager guide title, intro, steps, notes, and action when open', () => {
    const created = stubTabsCreate()
    const closedHtml = renderToStaticMarkup(
      createElement(PasswordImportGuide, {
        open: false,
        onOpenChange: () => {},
      }),
    )
    expect(closedHtml).toBe('')

    const html = renderToStaticMarkup(
      createElement(PasswordImportGuide, {
        open: true,
        onOpenChange: () => {},
      }),
    )

    const visibleText = decodeHtmlText(html)
    expect(visibleText).toContain(PASSWORD_IMPORT_GUIDE.title)
    expect(visibleText).toContain(PASSWORD_IMPORT_GUIDE.intro)
    for (const step of PASSWORD_IMPORT_GUIDE.steps) {
      expect(visibleText).toContain(step)
    }
    for (const note of PASSWORD_IMPORT_GUIDE.notes) {
      expect(visibleText).toContain(note)
    }
    expect(visibleText).toContain(PASSWORD_IMPORT_GUIDE.action)

    // P1: rendered guide copy makes no digit, "imported", "saved N", or "done" claim.
    expect(visibleText).not.toMatch(/\d/)
    expect(visibleText).not.toMatch(/\bimported\b/i)
    expect(visibleText).not.toMatch(/\bsaved\s+\d+/i)
    expect(visibleText).not.toMatch(/\bdone\b/i)

    const actionButton = capturedButtons.find(
      (button) => button.label === PASSWORD_IMPORT_GUIDE.action,
    )
    expect(actionButton).toBeDefined()
    actionButton?.onClick?.()
    expect(created).toEqual([{ url: PASSWORD_MANAGER_SETTINGS_URL }])
  })
})
