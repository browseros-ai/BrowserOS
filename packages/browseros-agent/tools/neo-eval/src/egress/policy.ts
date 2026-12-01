/**
 * What the eval's Neo may reach. The Neo container sits on an internal Docker network with no
 * route to this Mac, the LAN or the internet; its only way out is the gateway's egress proxy, and
 * every destination the proxy is asked for passes through these two checks:
 *
 *   checkHost(name, port)  before any DNS lookup: ports other than 80/443, names that only mean
 *                          something locally (localhost, *.internal such as host.docker.internal,
 *                          *.local, single-label container names) and the sites that publish the
 *                          benchmark's rubrics are refused by name
 *   checkAddress(ip)       after the proxy resolves the name itself: every address it resolves to
 *                          must be public; one private, loopback, link-local, CGNAT, reserved or
 *                          explicitly denied address (the Docker gateways) refuses the whole name,
 *                          so a public name that points inward is refused too
 *
 * The proxy then connects to exactly the address it checked, never re-resolving, so a DNS answer
 * that changes between check and connect cannot slip through. This file is mounted read-only into
 * the gateway container next to gateway.ts and imports only Node builtins.
 */

import { isIP } from 'node:net'

export interface EgressPolicy {
  /** Destination ports the proxy will open; anything else is refused. */
  allowedPorts: readonly number[]
  /** Exact names and suffixes (a leading dot means "and every subdomain") refused by name. */
  deniedHosts: readonly string[]
  /** Addresses refused on top of the reserved ranges: the Docker gateways and the host's address. */
  deniedIps: readonly string[]
}

export interface Refusal {
  reason: string
}

/** Names that only resolve locally, and the sites publishing the benchmark's rubrics. */
export const DEFAULT_DENIED_HOSTS: readonly string[] = [
  'localhost',
  '.localhost',
  '.internal',
  '.local',
  '.lan',
  '.home.arpa',
  // Odysseys v2 publishes every rubric (the answer key) on its site and in its GitHub repository.
  // HTTPS hides the path from a proxy, so GitHub's hosts are refused whole: no chosen task needs them.
  'odysseysbench.com',
  '.odysseysbench.com',
  'github.com',
  '.github.com',
  'githubusercontent.com',
  '.githubusercontent.com',
]

export const DEFAULT_POLICY: EgressPolicy = {
  allowedPorts: [80, 443],
  deniedHosts: DEFAULT_DENIED_HOSTS,
  deniedIps: [],
}

/** IPv4 ranges that are never the public internet (RFC 6890 and friends). */
const IPV4_RESERVED: ReadonlyArray<[string, number, string]> = [
  ['0.0.0.0', 8, 'this-network'],
  ['10.0.0.0', 8, 'private'],
  ['100.64.0.0', 10, 'cgnat'],
  ['127.0.0.0', 8, 'loopback'],
  ['169.254.0.0', 16, 'link-local'],
  ['172.16.0.0', 12, 'private'],
  ['192.0.0.0', 24, 'reserved'],
  ['192.0.2.0', 24, 'documentation'],
  ['192.88.99.0', 24, 'reserved'],
  ['192.168.0.0', 16, 'private'],
  ['198.18.0.0', 15, 'benchmarking'],
  ['198.51.100.0', 24, 'documentation'],
  ['203.0.113.0', 24, 'documentation'],
  ['224.0.0.0', 4, 'multicast'],
  ['240.0.0.0', 4, 'reserved'],
]

function ipv4ToInt(ip: string): number {
  return ip.split('.').reduce((acc, part) => acc * 256 + Number(part), 0)
}

function inRange(ip: string, base: string, bits: number): boolean {
  const size = 2 ** (32 - bits)
  const start = ipv4ToInt(base)
  const value = ipv4ToInt(ip)
  return value >= start && value < start + size
}

/** The 8 groups of an IPv6 address as numbers, or null when it does not parse. */
function ipv6Groups(ip: string): number[] | null {
  let text = ip.toLowerCase()
  const zone = text.indexOf('%')
  if (zone >= 0) text = text.slice(0, zone)
  // An embedded IPv4 tail (::ffff:1.2.3.4) becomes two groups.
  const tail = /(\d+\.\d+\.\d+\.\d+)$/.exec(text)
  if (tail?.[1]) {
    const value = ipv4ToInt(tail[1])
    text = `${text.slice(0, -tail[1].length)}${(value >>> 16).toString(16)}:${(value & 0xffff).toString(16)}`
  }
  const halves = text.split('::')
  if (halves.length > 2) return null
  const head = halves[0] ? halves[0].split(':') : []
  const rest = halves.length === 2 && halves[1] ? halves[1].split(':') : []
  const missing = 8 - head.length - rest.length
  if (halves.length === 1 && missing !== 0) return null
  if (missing < 0) return null
  const groups = [
    ...head,
    ...Array(halves.length === 2 ? missing : 0).fill('0'),
    ...rest,
  ]
  if (groups.length !== 8) return null
  const numbers = groups.map((group) => Number.parseInt(group, 16))
  return numbers.every((n) => Number.isInteger(n) && n >= 0 && n <= 0xffff)
    ? numbers
    : null
}

/**
 * Why `ip` is not a public address, or null when it is. IPv6 is allowed only inside global unicast
 * (2000::/3) minus documentation, 6to4 and Teredo, so mapped, NAT64, unique-local and link-local
 * forms of an inward address are all refused without listing each.
 */
export function nonPublicReason(ip: string): string | null {
  const family = isIP(ip)
  if (family === 4) {
    for (const [base, bits, reason] of IPV4_RESERVED) {
      if (inRange(ip, base, bits)) return reason
    }
    return null
  }
  if (family === 6) {
    const groups = ipv6Groups(ip)
    if (!groups) return 'unparsable-ipv6'
    const first = groups[0] ?? 0
    if ((first & 0xe000) !== 0x2000) return 'non-global-ipv6'
    if (first === 0x2001 && (groups[1] ?? 0) === 0x0db8) return 'documentation'
    if (first === 0x2002) return '6to4'
    if (first === 0x2001 && (groups[1] ?? 0) === 0) return 'teredo'
    return null
  }
  return 'not-an-address'
}

function normalizeHost(host: string): string {
  let name = host.trim().toLowerCase()
  if (name.startsWith('[') && name.endsWith(']')) name = name.slice(1, -1)
  while (name.endsWith('.')) name = name.slice(0, -1)
  return name
}

function matchesDenied(
  name: string,
  denied: readonly string[],
): string | undefined {
  return denied.find((entry) =>
    entry.startsWith('.') ? name.endsWith(entry) : name === entry,
  )
}

/** The name-level check, made before any DNS lookup. */
export function checkHost(
  host: string,
  port: number,
  policy: EgressPolicy,
): Refusal | null {
  if (!policy.allowedPorts.includes(port))
    return { reason: `port ${port} not allowed` }
  const name = normalizeHost(host)
  if (!name) return { reason: 'empty host' }
  if (isIP(name)) return checkAddress(name, policy)
  const denied = matchesDenied(name, policy.deniedHosts)
  if (denied) return { reason: `denied host (${denied})` }
  if (!name.includes('.')) return { reason: 'single-label name (local only)' }
  return null
}

/** The address-level check, made on every address the proxy resolved before it connects. */
export function checkAddress(ip: string, policy: EgressPolicy): Refusal | null {
  const address = normalizeHost(ip)
  if (policy.deniedIps.includes(address))
    return { reason: `denied address ${address}` }
  const reason = nonPublicReason(address)
  return reason ? { reason: `${reason} address ${address}` } : null
}

/**
 * All addresses must pass; the first refusal refuses the name. Returns the address to connect to,
 * IPv4 first (Docker Desktop has no IPv6 route out by default).
 */
export function pickAddress(
  addresses: ReadonlyArray<{ address: string; family: number }>,
  policy: EgressPolicy,
): { address: string } | Refusal {
  if (addresses.length === 0) return { reason: 'name did not resolve' }
  for (const entry of addresses) {
    const refusal = checkAddress(entry.address, policy)
    if (refusal)
      return { reason: `resolves to a refused address: ${refusal.reason}` }
  }
  const sorted = [...addresses].sort((a, b) => a.family - b.family)
  return { address: (sorted[0] as { address: string }).address }
}
