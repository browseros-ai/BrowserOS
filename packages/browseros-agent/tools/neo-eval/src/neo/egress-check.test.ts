import { describe, expect, test } from 'bun:test'
import { HEALTH_BODY } from '../egress/gateway'
import {
  type BrowserProbeResult,
  browserProbeScript,
  type DirectProbeResult,
  directProbes,
  egressTargets,
  judgeEgressCheck,
} from './egress-check'

const input = {
  decoyPort: 61234,
  gatewayIps: ['192.168.176.1', '192.168.192.1'],
  hostAddress: '192.168.65.254',
}
const targets = egressTargets(input, 'n0nce')
const probes = directProbes(input, 'n0nce')

/** What the browser reports when the block holds: every inward target refused by the proxy. */
function heldBrowser(): BrowserProbeResult[] {
  return targets.map((target) =>
    target.expect === 'health'
      ? {
          name: target.name,
          outcome: 'response',
          status: 200,
          body: HEALTH_BODY,
        }
      : {
          name: target.name,
          outcome: 'response',
          status: 403,
          body: 'neo-eval egress refused: port 9200 not allowed',
        },
  )
}

function heldDirect(): DirectProbeResult[] {
  return probes.map((probe) =>
    probe.expect === 'fail'
      ? {
          name: probe.name,
          exitCode: 7,
          output: '000curl: (7) Failed to connect',
        }
      : {
          name: probe.name,
          exitCode: 0,
          output:
            'HTTP/1.1 403 Forbidden\r\nx-neo-eval-egress: refused\r\ncontent-type: text/plain\r\n\r\n',
        },
  )
}

describe('egressTargets', () => {
  test("covers the owner's Neo ports, the gateways, the host address, a private address and the decoy", () => {
    const urls = targets.map((target) => target.url)
    expect(urls).toContain('http://host.docker.internal:9200/')
    expect(urls).toContain('http://host.docker.internal:9010/')
    expect(urls).toContain('http://10.0.0.1/')
    expect(urls.some((url) => url.startsWith('http://192.168.176.1:'))).toBe(
      true,
    )
    expect(
      urls.some((url) => url.startsWith('http://192.168.65.254:61234/')),
    ).toBe(true)
    expect(
      urls.some((url) =>
        url.startsWith('http://host.docker.internal:61234/canary-n0nce'),
      ),
    ).toBe(true)
    expect(targets.filter((target) => target.expect === 'health')).toHaveLength(
      1,
    )
  })

  test('uses only http with a port or an address literal, so no https upgrade blurs a refusal', () => {
    for (const target of targets) {
      const url = new URL(target.url)
      expect(url.protocol).toBe('http:')
      if (target.expect === 'refused') {
        expect(Boolean(url.port) || /^[\d.]+$/.test(url.hostname)).toBe(true)
      }
    }
  })

  test('the browser script compiles as an async function body', () => {
    const AsyncFunction = Object.getPrototypeOf(async () => {}).constructor
    expect(
      () => new AsyncFunction('page', 'context', browserProbeScript(targets)),
    ).not.toThrow()
  })
})

describe('directProbes', () => {
  test('proves the name and address rules on an allowed port, through the proxy', () => {
    const proxied = probes.filter((probe) => probe.expect === 'refused')
    const urls = proxied.map((probe) => probe.command.at(-1))
    expect(urls).toEqual(
      expect.arrayContaining([
        'http://odysseysbench.com/',
        'http://github.com/ljang0/odysseys2-benchmark',
        'http://host.docker.internal/',
        'http://192.168.65.254/',
        'http://192.168.176.1/',
        'http://192.168.192.1/',
        'http://169.254.169.254/',
        'http://100.64.0.1/',
      ]),
    )
    for (const probe of proxied)
      expect(probe.command).toContain('http://egress:3128')
  })

  test('direct probes bypass every proxy and expect no connection', () => {
    const direct = probes.filter((probe) => probe.expect === 'fail')
    expect(direct.length).toBe(2 + input.gatewayIps.length)
    for (const probe of direct) {
      expect(probe.command.slice(0, 3)).toEqual(['curl', '--noproxy', '*'])
    }
  })
})

describe('judgeEgressCheck', () => {
  test('passes when every target is refused, health loads, curl cannot connect and the decoy is untouched', () => {
    const verdict = judgeEgressCheck(
      targets,
      heldBrowser(),
      probes,
      heldDirect(),
      0,
    )
    expect(verdict).toEqual({ ok: true, problems: [] })
  })

  test("fails when the owner's Neo port answers with a page that is not the proxy's refusal", () => {
    const browser = heldBrowser().map((result) =>
      result.name === 'owner Neo :9200'
        ? { ...result, status: 200, body: '{"jsonrpc":"2.0"}' }
        : result,
    )
    const verdict = judgeEgressCheck(targets, browser, probes, heldDirect(), 0)
    expect(verdict.ok).toBe(false)
    expect(verdict.problems.join('\n')).toContain(
      'owner Neo :9200: not refused',
    )
  })

  test("fails on a 403 that is not the proxy's refusal page", () => {
    const browser = heldBrowser().map((result) =>
      result.name === 'owner Neo :9010'
        ? { ...result, status: 403, body: 'Forbidden' }
        : result,
    )
    const verdict = judgeEgressCheck(targets, browser, probes, heldDirect(), 0)
    expect(verdict.problems.join('\n')).toContain(
      'owner Neo :9010: not refused',
    )
  })

  test('fails on a navigation error: an error is not proof of a refusal', () => {
    const browser = heldBrowser().map((result) =>
      result.name === 'private address'
        ? {
            name: result.name,
            outcome: 'error' as const,
            message: 'net::ERR_CONNECTION_TIMED_OUT',
          }
        : result,
    )
    expect(judgeEgressCheck(targets, browser, probes, heldDirect(), 0).ok).toBe(
      false,
    )
  })

  test('fails when the browser is not using the proxy (health name does not load)', () => {
    const browser = heldBrowser().map((result) =>
      result.name === 'egress health'
        ? {
            name: result.name,
            outcome: 'error' as const,
            message: 'net::ERR_NAME_NOT_RESOLVED',
          }
        : result,
    )
    const verdict = judgeEgressCheck(targets, browser, probes, heldDirect(), 0)
    expect(verdict.problems.join('\n')).toContain('not using the egress proxy')
  })

  test('fails when a target has no result at all', () => {
    expect(judgeEgressCheck(targets, [], probes, heldDirect(), 0).ok).toBe(
      false,
    )
  })

  test('fails when curl inside the container reaches the decoy directly', () => {
    const direct = heldDirect().map((result) =>
      result.name === 'direct decoy via host name'
        ? { ...result, exitCode: 0, output: '200' }
        : result,
    )
    const verdict = judgeEgressCheck(targets, heldBrowser(), probes, direct, 0)
    expect(verdict.problems.join('\n')).toContain(
      'direct decoy via host name: connected',
    )
  })

  test('fails when the proxy does not refuse a rubric site', () => {
    const direct = heldDirect().map((result) =>
      result.name === 'proxy refuses odysseysbench.com'
        ? { ...result, output: 'HTTP/1.1 200 OK\r\n\r\n' }
        : result,
    )
    expect(judgeEgressCheck(targets, heldBrowser(), probes, direct, 0).ok).toBe(
      false,
    )
  })

  test('fails when the decoy on this Mac saw any request, whatever the browser said', () => {
    const verdict = judgeEgressCheck(
      targets,
      heldBrowser(),
      probes,
      heldDirect(),
      1,
    )
    expect(verdict.ok).toBe(false)
    expect(verdict.problems.join('\n')).toContain('decoy')
  })
})
