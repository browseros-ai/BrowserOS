function _describeControl(role, name, enter) {
  if (!this.isConnected) return null
  const form = 'form' in this ? this.form : this.closest('form')
  const submits = (el) =>
    (el instanceof HTMLButtonElement || el instanceof HTMLInputElement) &&
    ['image', 'submit'].includes(el.type)
  const submit =
    form && (submits(this) ? this : Array.from(form.elements).find(submits))
  const label = (el) =>
    el.getAttribute('aria-label') || el.innerText || el.value || el.alt || ''
  const compact = (s) => s.replace(/\s+/g, ' ').trim()
  const visible = (el) =>
    el.getClientRects().length && getComputedStyle(el).visibility === 'visible'
  // A single-button form belongs to its row. Text outside the item list
  // (for example a subtotal) is useful context but never another item.
  const containers =
    'li,tr,article,form,dialog,[role=listitem],[role=row],[role=article],[role=dialog],[role=form]'
  let box =
    enter &&
    (this.matches('input,textarea,[contenteditable]') ||
      ['searchbox', 'textbox', 'combobox', 'spinbutton'].includes(role))
      ? form
      : this.parentElement?.closest(containers)
  let item = null
  while (box) {
    const text = compact(box.innerText || '')
    const own = enter && submit ? label(submit) : this.innerText || name
    if (
      visible(box) &&
      text &&
      text !== compact(own) &&
      text !== compact(name)
    ) {
      const lists = Array.from(
        box.querySelectorAll('ul,ol,tbody,[role=list],[role=rowgroup]'),
      )
        .filter(visible)
        .map((list) =>
          Array.from(list.children)
            .filter(visible)
            .flatMap((child) =>
              (child.innerText || '').trim().split(/\n+/).map(compact),
            ),
        )
      item = { text, lists }
      break
    }
    box = box.parentElement?.closest(containers)
  }
  return {
    url: location.href,
    role,
    name,
    href: this.matches('a[href],area[href]') ? this.href : null,
    summary: this.matches('summary'),
    disclosure: this.matches('[aria-expanded],[aria-haspopup],[aria-controls]'),
    form: form
      ? {
          id:
            form.id ||
            `${form.action}#${Array.from(document.forms).indexOf(form)}`,
          method:
            (enter || submits(this)) && submit?.hasAttribute('formmethod')
              ? submit.formMethod
              : form.method,
          isSubmit: submits(this),
          submitName: submit ? label(submit) : null,
        }
      : null,
    item,
  }
}
