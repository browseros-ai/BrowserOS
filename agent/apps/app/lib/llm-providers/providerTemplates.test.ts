import { describe, expect, it } from 'bun:test'
import { providerTemplates } from './providerTemplates'

describe('providerTemplates', () => {
  it('uses ChatGPT as the display name for new ChatGPT providers', () => {
    const template = providerTemplates.find(
      (provider) => provider.id === 'chatgpt-pro',
    )

    expect(template).toMatchObject({
      name: 'ChatGPT',
      defaultModelId: 'gpt-5.5',
      contextWindow: 1050000,
    })
  })

  it('uses active catalog default models for OpenAI and OpenRouter templates', () => {
    const openai = providerTemplates.find(
      (provider) => provider.id === 'openai',
    )
    const openrouter = providerTemplates.find(
      (provider) => provider.id === 'openrouter',
    )

    expect(openai).toMatchObject({
      defaultModelId: 'gpt-5.5',
      contextWindow: 1050000,
    })
    expect(openrouter).toMatchObject({
      defaultModelId: 'anthropic/claude-sonnet-4.6',
      contextWindow: 1000000,
    })
  })
})
