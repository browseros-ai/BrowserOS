;(() => {
  const sensitive = __PRED__
  const hosts = new Set(['iframe', 'frame', 'object', 'embed', 'fencedframe'])
  function canShowDocument(el) {
    if (!hosts.has(el.localName)) return false
    if (el.localName === 'object' && el.contentWindow === null) return false
    // Integer client dimensions can round a visible subpixel frame to zero.
    const box = el.getBoundingClientRect()
    if (box.width === 0 || box.height === 0) return false
    return el.checkVisibility({
      opacityProperty: true,
      visibilityProperty: true,
    })
  }

  const roots = [document]
  for (const root of roots) {
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot) roots.push(el.shadowRoot)
      if (canShowDocument(el)) {
        // An unfocused frame can still show a prefilled private field.
        const child = el.contentDocument
        if (!child) return false
        roots.push(child)
      }
      if (el.tagName === 'INPUT' || el.hasAttribute('autocomplete')) {
        if (sensitive(el) && (el === root.activeElement || el.value))
          return false
      }
    }
  }
  return true
})()
