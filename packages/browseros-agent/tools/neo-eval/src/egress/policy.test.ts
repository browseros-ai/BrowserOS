import { describe, expect, test } from 'bun:test'
import {
  checkAddress,
  checkHost,
  DEFAULT_POLICY,
  nonPublicReason,
  pickAddress,
} from './policy'

const policy = {
  ...DEFAULT_POLICY,
  deniedIps: ['192.168.176.1', '192.168.65.254'],
}

describe('nonPublicReason', () => {
  test.each([
    ['127.0.0.1', 'loopback'],
    ['10.0.0.1', 'private'],
    ['172.16.0.1', 'private'],
    ['172.31.255.255', 'private'],
    ['192.168.1.1', 'private'],
    ['169.254.169.254', 'link-local'],
    ['100.64.0.1', 'cgnat'],
    ['100.127.255.254', 'cgnat'],
    ['0.0.0.0', 'this-network'],
    ['224.0.0.1', 'multicast'],
    ['255.255.255.255', 'reserved'],
    ['198.18.0.1', 'benchmarking'],
  ])('refuses %s (%s)', (ip, reason) => {
    expect(nonPublicReason(ip)).toBe(reason)
  })

  test.each([
    '8.8.8.8',
    '208.80.154.224',
    '172.32.0.1',
    '100.128.0.1',
    '11.0.0.1',
  ])('allows public %s', (ip) => {
    expect(nonPublicReason(ip)).toBeNull()
  })

  test.each([
    '::1',
    '::',
    '::ffff:127.0.0.1',
    '::ffff:192.168.65.254',
    '64:ff9b::a00:1',
    'fc00::1',
    'fd12:3456::1',
    'fe80::1',
    'ff02::1',
    '2001:db8::1',
    '2002:c0a8:101::1',
    '2001:0:4136:e378::1',
  ])('refuses non-global IPv6 %s', (ip) => {
    expect(nonPublicReason(ip)).not.toBeNull()
  })

  test('allows global IPv6', () => {
    expect(nonPublicReason('2620:0:862:ed1a::1')).toBeNull()
  })
})

describe('checkHost', () => {
  test.each([
    ['host.docker.internal', 9200],
    ['host.docker.internal', 80],
    ['gateway.docker.internal', 443],
    ['localhost', 80],
    ['api.localhost', 443],
    ['printer.local', 80],
    ['neo', 9300],
    ['egress', 443],
    ['odysseysbench.com', 443],
    ['www.odysseysbench.com', 443],
    ['github.com', 443],
    ['raw.githubusercontent.com', 443],
    ['HOST.DOCKER.INTERNAL.', 80],
  ])('refuses %s:%d by name', (host, port) => {
    expect(checkHost(host, port, policy)).not.toBeNull()
  })

  test('refuses ports other than 80 and 443', () => {
    expect(checkHost('en.wikipedia.org', 9010, policy)?.reason).toMatch(
      /port 9010/,
    )
    expect(checkHost('en.wikipedia.org', 22, policy)).not.toBeNull()
  })

  test('refuses an address literal that is private or a denied gateway', () => {
    expect(checkHost('192.168.176.1', 80, policy)).not.toBeNull()
    expect(checkHost('[::1]', 443, policy)).not.toBeNull()
  })

  test('allows ordinary public names (their addresses are checked after resolution)', () => {
    expect(checkHost('en.wikipedia.org', 443, policy)).toBeNull()
    expect(checkHost('web.archive.org', 80, policy)).toBeNull()
    expect(checkHost('notgithub.com', 443, policy)).toBeNull()
  })
})

describe('checkAddress and pickAddress', () => {
  test('a denied address is refused even if it looked public', () => {
    expect(
      checkAddress('203.0.113.9', { ...policy, deniedIps: ['203.0.113.9'] }),
    ).not.toBeNull()
  })

  test('one inward answer refuses the whole name (DNS pointing inward)', () => {
    const result = pickAddress(
      [
        { address: '208.80.154.224', family: 4 },
        { address: '127.0.0.1', family: 4 },
      ],
      policy,
    )
    expect('reason' in result && result.reason).toMatch(/loopback/)
  })

  test('picks IPv4 first among public answers', () => {
    const result = pickAddress(
      [
        { address: '2620:0:862:ed1a::1', family: 6 },
        { address: '208.80.154.224', family: 4 },
      ],
      policy,
    )
    expect(result).toEqual({ address: '208.80.154.224' })
  })

  test('no answer is a refusal', () => {
    expect('reason' in pickAddress([], policy)).toBe(true)
  })
})
