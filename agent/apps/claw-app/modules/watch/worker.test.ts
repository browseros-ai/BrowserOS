import { afterEach, expect, it, mock, spyOn } from 'bun:test'
import { watchTab } from './worker'

const originalChrome = Object.getOwnPropertyDescriptor(globalThis, 'chrome')

afterEach(() => {
  if (originalChrome) {
    Object.defineProperty(globalThis, 'chrome', originalChrome)
  } else {
    Reflect.deleteProperty(globalThis, 'chrome')
  }
})

function fixture() {
  const target = {
    id: 42,
    windowId: 9,
    active: false,
    incognito: false,
    url: 'https://fixture.invalid/',
  }
  const decoy = { ...target, id: 41, active: true }
  const owner = {
    id: 9,
    incognito: false,
    type: 'normal' as chrome.windows.Window['type'],
    focused: false,
    tabs: [decoy, target],
  }
  const extension = { inIncognitoContext: false }
  const activate = mock(async () => {
    decoy.active = false
    target.active = true
    return { ...target }
  })
  const focus = mock(async () => {
    owner.focused = true
    return { ...owner }
  })
  Object.defineProperty(globalThis, 'chrome', {
    configurable: true,
    value: {
      extension,
      tabs: { update: activate },
      windows: { get: async () => owner, update: focus },
    },
  })
  const watch = (expiresAt = Date.now() + 5000) => watchTab(42, 9, expiresAt)
  return { watch, owner, target, decoy, extension, activate, focus }
}

it('activates the requested tab and focuses its window despite a matching URL', async () => {
  const { watch, activate, focus } = fixture()
  expect(await watch()).toBe(true)
  expect(activate).toHaveBeenCalledWith(42, { active: true })
  expect(focus).toHaveBeenCalledWith(9, { focused: true })
})

it('rejects private, missing, moved or mismatched targets before activation', async () => {
  const { watch, owner, target, extension, activate, focus } = fixture()
  extension.inIncognitoContext = true
  expect(await watch()).toBe(false)
  extension.inIncognitoContext = false
  owner.incognito = true
  expect(await watch()).toBe(false)
  owner.incognito = false
  target.incognito = true
  expect(await watch()).toBe(false)
  target.incognito = false
  owner.type = 'popup'
  expect(await watch()).toBe(false)
  owner.type = 'normal'
  owner.tabs.push({ ...target })
  expect(await watch()).toBe(false)
  owner.tabs.pop()
  target.windowId = 7
  expect(await watch()).toBe(false)
  target.windowId = 9
  owner.tabs.pop()
  expect(await watch()).toBe(false)
  expect(activate).not.toHaveBeenCalled()
  expect(focus).not.toHaveBeenCalled()
})

it('never raises a window when the tab changes during activation', async () => {
  const { watch, target, activate, focus } = fixture()
  activate.mockResolvedValueOnce({ ...target, active: true, windowId: 10 })
  expect(await watch()).toBe(false)
  activate.mockResolvedValueOnce({ ...target, active: true })
  expect(await watch()).toBe(false)
  activate.mockRejectedValueOnce(new Error('Tab closed'))
  expect(await watch()).toBe(false)
  expect(focus).not.toHaveBeenCalled()
})

it('checks the deadline before each mutation', async () => {
  const { watch, target, decoy, activate, focus } = fixture()
  using clock = spyOn(Date, 'now').mockReturnValue(100)
  expect(await watch(100)).toBe(false)
  expect(activate).not.toHaveBeenCalled()
  activate.mockImplementationOnce(async () => {
    clock.mockReturnValue(200)
    decoy.active = false
    target.active = true
    return { ...target }
  })
  expect(await watch(200)).toBe(false)
  expect(focus).not.toHaveBeenCalled()
})

it('rejects invalid handles before reading a window', async () => {
  fixture()
  const get = spyOn(chrome.windows, 'get')
  const deadline = Date.now() + 5000
  for (const invalid of [0, -1, 1.5, Number.MAX_SAFE_INTEGER + 1]) {
    expect(await watchTab(invalid, 9, deadline)).toBe(false)
    expect(await watchTab(42, invalid, deadline)).toBe(false)
  }
  expect(get).not.toHaveBeenCalled()
})

it('reports failure when the window or active tab did not stay focused', async () => {
  const { watch, owner, target, decoy, focus } = fixture()
  focus.mockResolvedValueOnce({ ...owner, focused: true })
  expect(await watch()).toBe(false)
  focus.mockImplementationOnce(async () => {
    owner.focused = true
    decoy.active = true
    target.active = false
    return { ...owner }
  })
  expect(await watch()).toBe(false)
  expect(focus).toHaveBeenCalledTimes(2)
})
