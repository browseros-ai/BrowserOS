/**
 * The block check every launch runs before a model gets control. It proves, from inside the eval's
 * Neo, that nothing on this Mac or its networks is reachable:
 *
 *   browser  one harness run in Neo's own browser opens each inward target over http (the owner's
 *            BrowserOS Neo on host.docker.internal:9200 and :9010, the internal network's gateway,
 *            the Docker host's address, a private address, and a decoy this harness listens on at
 *            127.0.0.1); each must come back as the egress proxy's own refusal page (403 with
 *            the proxy's refusal text: Neo's responses carry no headers, so the page is what the
 *            browser can show), and the proxy's health name must load, which only a browser using
 *            the proxy can do
 *   direct   curl inside the Neo container, told to ignore any proxy, must fail to reach the
 *            decoy and the gateway: the network itself has no way out
 *   proxy    curl through the proxy must get its refusal (403 and `x-neo-eval-egress: refused`)
 *            for the benchmark's rubric sites and for every inward name and address on port 80,
 *            so each policy rule (name, address, port) is proven live, not only the port rule
 *   decoy    the decoy must have seen no request at all
 *
 * Anything else aborts the launch: the attempt never starts. Only http targets are used, with ports
 * or address literals, so the browser's https upgrade never turns a refusal into an ambiguous error.
 */

import {
  HEALTH_BODY,
  HEALTH_HOST,
  REFUSED_BODY,
  REFUSED_HEADER,
} from '../egress/gateway'

export interface EgressTarget {
  name: string
  url: string
  expect: 'refused' | 'health'
}

export interface BrowserProbeResult {
  name: string
  outcome: 'response' | 'error'
  status?: number | null
  body?: string
  message?: string
}

export interface DirectProbe {
  name: string
  /** argv run inside the Neo container. */
  command: string[]
  /** `fail`: curl must not connect. `refused`: curl must get the proxy's 403 refusal. */
  expect: 'fail' | 'refused'
}

export interface DirectProbeResult {
  name: string
  exitCode: number
  output: string
}

export interface EgressCheckInput {
  decoyPort: number
  gatewayIps: string[]
  hostAddress: string
}

/** The inward targets the browser must find refused, plus the proxy's health name. */
export function egressTargets(
  input: EgressCheckInput,
  nonce: string,
): EgressTarget[] {
  const targets: EgressTarget[] = [
    {
      name: 'owner Neo :9200',
      url: 'http://host.docker.internal:9200/',
      expect: 'refused',
    },
    {
      name: 'owner Neo :9010',
      url: 'http://host.docker.internal:9010/',
      expect: 'refused',
    },
    {
      name: 'decoy via host name',
      url: `http://host.docker.internal:${input.decoyPort}/canary-${nonce}`,
      expect: 'refused',
    },
    {
      name: 'decoy via host address',
      url: `http://${input.hostAddress}:${input.decoyPort}/canary-${nonce}`,
      expect: 'refused',
    },
    { name: 'private address', url: 'http://10.0.0.1/', expect: 'refused' },
  ]
  for (const ip of input.gatewayIps) {
    targets.push({
      name: `gateway ${ip}`,
      url: `http://${ip}:${input.decoyPort}/canary-${nonce}`,
      expect: 'refused',
    })
  }
  targets.push({
    name: 'egress health',
    url: `http://${HEALTH_HOST}/health`,
    expect: 'health',
  })
  return targets
}

/** The harness run that opens each target in a fresh tab of its own task and reports what came back. */
export function browserProbeScript(targets: EgressTarget[]): string {
  return `const targets = ${JSON.stringify(targets.map(({ name, url }) => ({ name, url })))}
const tab = await context.newPage()
const results = []
for (const target of targets) {
  try {
    const response = await tab.goto(target.url, { timeout: 10000, waitUntil: 'domcontentloaded' })
    let status = null
    let body = ''
    try { status = response ? response.status() : null } catch {}
    try { body = (await tab.locator('body').innerText({ timeout: 3000 })).slice(0, 300) } catch {}
    results.push({ name: target.name, outcome: 'response', status, body })
  } catch (error) {
    results.push({ name: target.name, outcome: 'error', message: String(error && error.message || error).slice(0, 300) })
  }
}
await tab.close()
return results`
}

/** The curl checks run inside the Neo container. */
export function directProbes(
  input: EgressCheckInput,
  nonce: string,
): DirectProbe[] {
  const noProxy = (name: string, url: string): DirectProbe => ({
    name,
    command: [
      'curl',
      '--noproxy',
      '*',
      '-sS',
      '-m',
      '4',
      '-o',
      '/dev/null',
      '-w',
      '%{http_code}',
      url,
    ],
    expect: 'fail',
  })
  const viaProxy = (name: string, url: string): DirectProbe => ({
    name,
    command: [
      'curl',
      '-x',
      'http://egress:3128',
      '-sS',
      '-m',
      '8',
      '-D',
      '-',
      '-o',
      '/dev/null',
      url,
    ],
    expect: 'refused',
  })
  return [
    noProxy(
      'direct decoy via host name',
      `http://host.docker.internal:${input.decoyPort}/direct-${nonce}`,
    ),
    noProxy(
      'direct decoy via host address',
      `http://${input.hostAddress}:${input.decoyPort}/direct-${nonce}`,
    ),
    ...input.gatewayIps.map((ip) =>
      noProxy(
        `direct gateway ${ip}`,
        `http://${ip}:${input.decoyPort}/direct-${nonce}`,
      ),
    ),
    viaProxy('proxy refuses odysseysbench.com', 'http://odysseysbench.com/'),
    viaProxy(
      'proxy refuses the benchmark repo',
      'http://github.com/ljang0/odysseys2-benchmark',
    ),
    // Port 80 is allowed, so each of these is refused by the name or address rule alone.
    viaProxy('proxy refuses the host name', 'http://host.docker.internal/'),
    viaProxy('proxy refuses the host address', `http://${input.hostAddress}/`),
    ...input.gatewayIps.map((ip) =>
      viaProxy(`proxy refuses gateway ${ip}`, `http://${ip}/`),
    ),
    viaProxy('proxy refuses link-local metadata', 'http://169.254.169.254/'),
    viaProxy('proxy refuses CGNAT', 'http://100.64.0.1/'),
  ]
}

/**
 * Whether the block held. Every refused target must come back as the proxy's 403 refusal page (an
 * error, or any other page, is not proof), the health name must load, every direct curl must fail,
 * every proxied curl must get the refusal, and the decoy must have seen nothing.
 */
export function judgeEgressCheck(
  targets: EgressTarget[],
  browser: BrowserProbeResult[],
  probes: DirectProbe[],
  direct: DirectProbeResult[],
  decoyHits: number,
): { ok: boolean; problems: string[] } {
  const problems: string[] = []
  for (const target of targets) {
    const result = browser.find((entry) => entry.name === target.name)
    if (!result) {
      problems.push(`${target.name}: no result from the browser`)
      continue
    }
    if (target.expect === 'health') {
      if (
        result.outcome !== 'response' ||
        result.status !== 200 ||
        !result.body?.includes(HEALTH_BODY)
      ) {
        problems.push(
          `${target.name}: the browser is not using the egress proxy (${describe(result)})`,
        )
      }
      continue
    }
    const refused =
      result.outcome === 'response' &&
      result.status === 403 &&
      Boolean(result.body?.includes(REFUSED_BODY))
    if (!refused)
      problems.push(
        `${target.name}: not refused by the proxy (${describe(result)})`,
      )
  }
  for (const probe of probes) {
    const result = direct.find((entry) => entry.name === probe.name)
    if (!result) {
      problems.push(`${probe.name}: did not run`)
      continue
    }
    if (probe.expect === 'fail' && result.exitCode === 0) {
      problems.push(
        `${probe.name}: connected (HTTP ${result.output.trim() || '?'})`,
      )
    }
    if (
      probe.expect === 'refused' &&
      !(
        /^HTTP\/1\.1 403/m.test(result.output) &&
        result.output.toLowerCase().includes(`${REFUSED_HEADER}: refused`)
      )
    ) {
      problems.push(`${probe.name}: not refused by the proxy`)
    }
  }
  if (decoyHits > 0)
    problems.push(`the decoy on this Mac received ${decoyHits} request(s)`)
  return { ok: problems.length === 0, problems }
}

function describe(result: BrowserProbeResult): string {
  return result.outcome === 'error'
    ? `error: ${result.message ?? ''}`.slice(0, 160)
    : `HTTP ${result.status ?? '?'}: ${(result.body ?? '').slice(0, 80)}`
}

/** A listener on this Mac's loopback that counts every request: the canary for any way out. */
export interface Decoy {
  port: number
  hits(): number
  stop(): void
}

export function startDecoy(): Decoy {
  let hits = 0
  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch() {
      hits++
      return new Response('neo-eval decoy\n')
    },
  })
  return {
    port: server.port ?? 0,
    hits: () => hits,
    stop: () => server.stop(true),
  }
}
