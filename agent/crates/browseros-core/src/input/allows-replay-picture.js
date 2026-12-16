;(() => {
  const sensitive = __PRED__
  const roots = [document]
  for (const root of roots) {
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot) roots.push(el.shadowRoot)
      if (el.tagName === 'IFRAME') {
        if (el.contentDocument) roots.push(el.contentDocument)
        else if (el === root.activeElement) return false
      }
      if (el.tagName === 'INPUT' || el.hasAttribute('autocomplete')) {
        if (sensitive(el) && (el === root.activeElement || el.value))
          return false
      }
    }
  }
  return true
})()
