import { z } from 'zod/v4'
import { defineTool, errorResult, textResult } from './framework'
import { resolveUploadFiles, UploadPolicyError } from './upload-policy'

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

    // Paths are checked only after the page and ref resolve (inside uploadFile), so an invalid
    // target cannot probe which local paths exist. The browser gets the resolved paths: they
    // are the files the policy checked. The result reports the caller's own paths.
    const input = ctx.session.input(args.page)
    try {
      await input.uploadFile(args.ref, files, resolveUploadFiles)
    } catch (error) {
      if (error instanceof UploadPolicyError) return errorResult(error.message)
      throw error
    }
    return textResult(`Uploaded ${files.length} file(s) to ${args.ref}`, {
      page: args.page,
      ref: args.ref,
      files,
      uploaded: files.length,
    })
  },
})
