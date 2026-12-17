/**
 * The takeover bar has an open shadow root. The working overlay has a closed
 * one that a snapshot can seed. Hide both roots from selectors and snapshots.
 */
const BROWSEROS_UI_HOSTS: ReadonlySet<string> = new Set([
  'browseros-neo-takeover',
  'browseros-agent-overlay',
])

/** Whether `element` hosts BrowserOS's own UI rather than the page's. */
export function isBrowserOSUi(element: Element): boolean {
  return BROWSEROS_UI_HOSTS.has(element.localName)
}
