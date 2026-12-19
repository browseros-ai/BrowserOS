import { z } from 'zod/v4'
import { defineTool, errorResult, textResult } from './framework'
import { resolveUploadFiles } from './upload-policy'

export const upload = defineTool({
  name: 'upload',
  description:
    'Set local file path(s) on a file input using a ref from the last snapshot. Use for <input type="file"> upload flows; files must exist on the server filesystem, given as absolute paths. Keys, credentials and browser profile data are refused.',
  input: z
    .object({
      page: z.number().int().describe('Page id from `tabs`.'),
      ref: z
        .string()
        .describe('Ref of the <input type="file"> element, e.g. "e12".'),
      file: z.string().optional().describe('Single local file path to upload.'),
      files: z
        .array(z.string())
        .optional()
        .describe('Local file paths to upload.'),
    })
    .strict(),
  annotations: {
    title: 'Upload file to page',
    destructiveHint: true,
  },
  handler: async (args, ctx) => {
    const files = args.files ?? (args.file === undefined ? [] : [args.file])
    if (files.length === 0) {
      return errorResult('upload: provide file or files[].')
    }

    // Hand the browser the resolved paths: they are the files the policy checked.
    let resolved: string[]
    try {
      resolved = await resolveUploadFiles(files)
    } catch (error) {
      return errorResult(error instanceof Error ? error.message : String(error))
    }
    await ctx.session.input(args.page).uploadFile(args.ref, resolved)
    return textResult(`Uploaded ${files.length} file(s) to ${args.ref}`, {
      page: args.page,
      ref: args.ref,
      files: resolved,
      uploaded: resolved.length,
    })
  },
})
