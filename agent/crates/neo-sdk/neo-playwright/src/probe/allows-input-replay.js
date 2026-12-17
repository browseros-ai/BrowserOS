// biome-ignore lint/correctness/noUnusedVariables: Rust sends this declaration through Runtime.callFunctionOn.
function allowsInputReplay(call) {
  const sensitive = __PRED__
  const controls = 'input, textarea, select, button'
  function connectedPin(request) {
    const node = globalThis.__neoProbe?.call(request, globalThis, [])
    return node?.isConnected && node.ownerDocument === document ? node : null
  }

  if (call) {
    const target = connectedPin(call)
    if (!target || sensitive(target)) return false
    if (target.matches(controls)) return true
    // A contenteditable descendant can share its editing host's protected
    // value. It never redirects to a label's control.
    if (target.isContentEditable) return false
    // A fill can set a value directly on the control a label identifies.
    const control = target.closest('label')?.control
    return (
      !!control?.isConnected && control.matches(controls) && !sensitive(control)
    )
  }

  // CDP routes keyboard input to the focused frame. Only admit a known
  // control at the end of the chain. An opaque frame or a closed shadow
  // host can hide the actual recipient.
  let field = document.activeElement
  while (field?.isConnected) {
    if (sensitive(field)) return false
    if (field.matches('iframe, frame')) {
      field = field.contentDocument?.activeElement
    } else if (field.shadowRoot?.activeElement) {
      field = field.shadowRoot.activeElement
    } else {
      return field.matches(controls)
    }
  }
  return false
}
