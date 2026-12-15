/** Pictures for tests: whole JPEGs that any decoder opens, as Neo's screenshots are. */

/** One grey pixel, baseline JPEG. */
const PIXEL = Buffer.from(
  '/9j/2wBDAAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQH/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAAAP/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AP//Z',
  'base64',
)

/** The pixel with `label` in its comment segment, so a test can tell two pictures apart. */
export function jpeg(label: string | number) {
  const comment = Buffer.from(String(label))
  return Buffer.concat([
    PIXEL.subarray(0, 2),
    Buffer.from([0xff, 0xfe, 0, comment.length + 2]),
    comment,
    PIXEL.subarray(2),
  ])
}
