import { afterEach, describe, expect, it } from 'bun:test'
import {
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { isProtectedPath, resolveUploadFiles } from './upload-policy'

const dirs: string[] = []

function tempDir(): string {
  const dir = mkdtempSync(join(tmpdir(), 'upload-policy-'))
  dirs.push(dir)
  return dir
}

afterEach(() => {
  for (const dir of dirs.splice(0))
    rmSync(dir, { recursive: true, force: true })
})

describe('resolveUploadFiles', () => {
  it('resolves an ordinary file to its real path', async () => {
    const dir = tempDir()
    const file = join(dir, 'report.pdf')
    writeFileSync(file, 'bytes')

    expect(await resolveUploadFiles([join(dir, '.', 'report.pdf')])).toEqual([
      realpathSync(file),
    ])
  })

  it('refuses a relative path', async () => {
    await expect(resolveUploadFiles(['notes.txt'])).rejects.toThrow(
      'must be absolute',
    )
  })

  it('refuses a directory', async () => {
    await expect(resolveUploadFiles([tempDir()])).rejects.toThrow('not a file')
  })

  it('refuses a missing file', async () => {
    await expect(
      resolveUploadFiles([join(tempDir(), 'missing.txt')]),
    ).rejects.toThrow('Cannot upload')
  })

  it('refuses a file inside an .ssh folder wherever it is', async () => {
    const ssh = join(tempDir(), 'project', '.ssh')
    mkdirSync(ssh, { recursive: true })
    const key = join(ssh, 'id_ed25519')
    writeFileSync(key, '-----BEGIN OPENSSH PRIVATE KEY-----')

    await expect(resolveUploadFiles([key])).rejects.toThrow(
      'protected location',
    )
  })

  it.skipIf(process.platform === 'win32')(
    'refuses a symlink that points into a secret folder',
    async () => {
      const dir = tempDir()
      mkdirSync(join(dir, '.ssh'))
      const key = join(dir, '.ssh', 'id_rsa')
      writeFileSync(key, 'secret')
      const innocent = join(dir, 'photo.jpg')
      symlinkSync(key, innocent)

      await expect(resolveUploadFiles([innocent])).rejects.toThrow(
        'protected location',
      )
    },
  )
})

describe('isProtectedPath', () => {
  const home = process.platform === 'win32' ? 'C:\\Users\\me' : '/home/me'
  const roots = [join(home, '.aws'), join(home, '.config', 'gcloud')]

  it('matches files inside a protected root', () => {
    expect(isProtectedPath(join(home, '.aws', 'credentials'), roots)).toBe(true)
    expect(
      isProtectedPath(join(home, '.config', 'gcloud', 'adc.json'), roots),
    ).toBe(true)
  })

  it('does not match siblings that share a prefix', () => {
    expect(isProtectedPath(join(home, '.aws-notes.txt'), roots)).toBe(false)
    expect(isProtectedPath(join(home, 'Documents', 'cv.pdf'), roots)).toBe(
      false,
    )
  })
})
