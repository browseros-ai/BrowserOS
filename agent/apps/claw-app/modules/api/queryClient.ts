import { QueryClient } from '@tanstack/react-query'
import { followPlan } from './connectors.hooks'

export const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      retry: 1,
      staleTime: 30_000,
    },
  },
})

// For as long as the app runs: which screens are open makes no difference to it.
followPlan(queryClient)
