function _describeControl(role, name, enter, requireFocus) {
  if (
    !this.isConnected ||
    (requireFocus && this.getRootNode().activeElement !== this)
  )
    return null
  const form = 'form' in this ? this.form : this.closest('form')
  const submits = (el) =>
    (el instanceof HTMLButtonElement || el instanceof HTMLInputElement) &&
    ['image', 'submit'].includes(el.type)
  // form.elements omits image inputs. The default submitter is the first
  // in tree order with this form owner, including controls outside the form.
  const defaultSubmitter = () => {
    if (!enter) return null
    for (const el of this.getRootNode().querySelectorAll('button,input')) {
      if (el.form === form && submits(el)) return el
    }
  }
  const submit = form && (submits(this) ? this : defaultSubmitter())
  const label = (el) =>
    el.getAttribute('aria-label') || el.innerText || el.value || el.alt || ''
  const compact = (s) => s.replace(/\s+/g, ' ').trim()
  const visible = (el) =>
    el.getClientRects().length && getComputedStyle(el).visibility === 'visible'
  const roleOf = (el) => {
    const explicit = el.getAttribute('role')?.trim().split(/\s+/)[0]
    if (explicit) return explicit
    if (
      el.matches(
        'button,input[type=button],input[type=submit],input[type=image],input[type=reset]',
      )
    )
      return 'button'
    if (el.matches('a[href],area[href]')) return 'link'
    if (el.matches('input[type=checkbox]')) return 'checkbox'
    if (el.matches('input[type=radio]')) return 'radio'
    if (el.matches('textarea,input:not([type]),input[type=text]'))
      return 'textbox'
    if (el.matches('select')) return 'combobox'
    return null
  }
  // A single-button form belongs to its row. Text outside the item list
  // (for example a subtotal) is useful context but never another item.
  const containers =
    'li,tr,article,fieldset,form,dialog,[role=group],[role=alertdialog],[role=listitem],[role=row],[role=article],[role=dialog],[role=form]'
  let box =
    enter &&
    (this.matches('input,textarea,[contenteditable]') ||
      ['searchbox', 'textbox', 'combobox', 'spinbutton'].includes(role))
      ? form
      : this.parentElement?.closest(containers)
  let item = null
  const peerRows = []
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
      // The siblings on the path to the containing item are disjoint.
      // Check each branch once, including controls with identical labels.
      const candidates = []
      let row = null
      for (let node = this; node && node !== box; node = node.parentElement) {
        const peers = Array.from(node.parentElement?.children ?? []).filter(
          (el) => el !== node,
        )
        // A sold-out row need not have a control or use a particular tag.
        // Only cells and a bare checkout action beside its list share text.
        if (
          !row &&
          node !== this &&
          peers.length &&
          !node.matches('td,th,[role=cell],[role=gridcell]') &&
          !(
            peers.length === 1 &&
            peers[0].matches('ul,ol,[role=list]') &&
            compact(node.innerText || '') === compact(this.innerText || '')
          )
        ) {
          row = node
        }
        for (const branch of peers) {
          if (
            roleOf(branch) !== role &&
            !Array.from(branch.querySelectorAll('*')).some(
              (el) => roleOf(el) === role,
            )
          )
            continue
          const text = compact(branch.innerText || '')
          if (text) {
            const controls = row ? peerRows : candidates
            controls.push({ text, role })
          }
        }
      }
      item = {
        text: row ? compact(row.innerText || '') : text,
        lists,
        candidates,
      }
      break
    }
    box = box.parentElement?.closest(containers)
  }
  const expanded = this.getAttribute('aria-expanded')?.toLowerCase()
  return {
    url: location.href,
    role,
    name,
    href: this.matches('a[href],area[href]') ? this.href : null,
    summary: this.matches('details > summary'),
    expanded:
      expanded === 'true' || expanded === 'false' ? expanded === 'true' : null,
    form: form
      ? {
          id:
            form.id ||
            `${form.action}#${Array.from(document.forms).indexOf(form)}`,
          action: submit?.hasAttribute('formaction')
            ? submit.formAction
            : form.action,
          method:
            (enter || submits(this)) && submit?.hasAttribute('formmethod')
              ? submit.formMethod
              : form.method,
          isSubmit: submits(this),
          submitName: submit ? label(submit) : null,
        }
      : null,
    item,
    peerRows,
  }
}
