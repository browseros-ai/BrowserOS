/** The server calls this only in the owning cockpit worker. Keep browser
 * details inside that profile and acknowledge only a confirmed jump. */
export async function watchTab(
  tabId: number,
  windowId: number,
  expiresAt: number,
): Promise<boolean> {
  if (
    chrome.extension?.inIncognitoContext !== false ||
    !Number.isSafeInteger(tabId) ||
    tabId <= 0 ||
    !Number.isSafeInteger(windowId) ||
    windowId <= 0 ||
    !Number.isSafeInteger(expiresAt) ||
    Date.now() >= expiresAt
  )
    return false

  const matchesTab = (tab: chrome.tabs.Tab) =>
    tab.id === tabId && tab.windowId === windowId && tab.incognito === false
  const matchesWindow = (win: chrome.windows.Window) =>
    win.id === windowId && win.type === 'normal' && win.incognito === false

  // A single snapshot pairs the active tab with its window. A move or a
  // changed selection during activation must never redirect the focus call.
  const checkWindow = async (stage: 'initial' | 'active' | 'focused') => {
    const win = await chrome.windows.get(windowId, { populate: true })
    if (!matchesWindow(win) || !win.tabs || Date.now() >= expiresAt)
      return false
    const matches = win.tabs.filter((tab) => tab.id === tabId)
    if (matches.length !== 1 || !matchesTab(matches[0])) return false
    if (stage === 'initial') return true
    if (
      !matches[0].active ||
      win.tabs.some((tab) => tab.id !== tabId && tab.active)
    )
      return false
    return stage !== 'focused' || win.focused === true
  }

  try {
    if (!(await checkWindow('initial'))) return false
    const tab = await chrome.tabs.update(tabId, { active: true })
    if (!tab?.active || !matchesTab(tab) || !(await checkWindow('active')))
      return false
    const win = await chrome.windows.update(windowId, { focused: true })
    return (
      matchesWindow(win) &&
      win.focused === true &&
      (await checkWindow('focused'))
    )
  } catch {
    return false
  }
}
