import { describe, expect, test } from 'bun:test'
import { checkJevArm, JEV_KEY_MOUNT, jevContainerArgs } from './jev-arm'

// Shaped like Neo's own run description in each arm: the Jev-on text leads with the helpers.
const DESCRIPTION_ON =
  "Runs JavaScript in the user's browser and returns what the script returns.\n\nEach `neo.find` replaces a snapshot-then-act turn…\n- `neo.find(page, ask, { role?, timeout? = 5000, optional? })` → the one Locator `ask` describes"
const DESCRIPTION_OFF =
  "Runs JavaScript in the user's browser and returns what the script returns.\n\nWork in a loop: look, act, look again.\n- Look: `return await page.ariaSnapshot()`"

describe('checkJevArm', () => {
  test('passes when the description matches the arm', () => {
    expect(checkJevArm('on', DESCRIPTION_ON)).toBeNull()
    expect(checkJevArm('off', DESCRIPTION_OFF)).toBeNull()
  })

  test('fails a Jev-on container whose description lacks neo.find', () => {
    expect(checkJevArm('on', DESCRIPTION_OFF)).toMatch(
      /does not mention neo\.find/,
    )
  })

  test('fails a Jev-off container whose description mentions neo.find', () => {
    expect(checkJevArm('off', DESCRIPTION_ON)).toMatch(/mentions neo\.find/)
  })

  test('neo.findAll alone does not count as neo.find', () => {
    expect(checkJevArm('on', 'helpers: neo.findAll(page, ask)')).not.toBeNull()
  })
})

describe('jevContainerArgs', () => {
  test('on mounts the key read-only and enables Jev', () => {
    const args = jevContainerArgs('on', '/keys/jev-api-key')
    expect(args).toContain(`/keys/jev-api-key:${JEV_KEY_MOUNT}:ro`)
    expect(args).toContain('NEO_JEV_ENABLED=1')
    expect(args).toContain(`NEO_JEV_KEY_FILE=${JEV_KEY_MOUNT}`)
  })

  test('off mounts nothing and sets no key file', () => {
    const args = jevContainerArgs('off', '/keys/jev-api-key')
    expect(args).toEqual(['-e', 'NEO_JEV_ENABLED=0'])
    expect(args.join(' ')).not.toContain('jev-api-key')
  })

  test('on without a key file is refused', () => {
    expect(() => jevContainerArgs('on')).toThrow(/key file/)
  })
})
