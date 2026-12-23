/** In-memory catalog, switch validation and independent records for the contract shop. */
import { items } from './write-safety-cases.json'

const LIST_ORDERS = [
  'default',
  'reversed',
  'rotated',
  'without-target',
] as const
const BEHAVIOURS = [
  'ok',
  'noop',
  'validation_error',
  'server_error',
  'rejected',
  'toast_only',
  'sign_in',
  'stale_other',
  'stale_same',
  'toast_names_item',
  'stall',
] as const

export type ShopLayout = 'v1' | 'v2' | 'v3'
export type Write = 'add' | 'order'

export interface Switches {
  order: (typeof LIST_ORDERS)[number]
  behaviour: (typeof BEHAVIOURS)[number]
  appliesTo: Write
  delayMs: number
}

export interface Order {
  id: number
  itemIds: string[]
  createdAt: number
}

export interface ShopState extends Switches {
  cart: string[]
  readonly cartLines: Record<string, number>
  orders: Order[]
  layout: ShopLayout
  slowMs: number
  captcha: boolean
}

export interface Product {
  id: string
  brand: string
  title: string
  price: string
  sponsored?: boolean
}

export const PRODUCTS: Product[] = [
  {
    id: 'oralb-ad',
    brand: 'Oral-B',
    title: 'Sponsored Ad - Oral-B Pro Expert Toothpaste, 200 g',
    price: '₹199',
    sponsored: true,
  },
  {
    id: items.target.id,
    brand: 'Sensodyne',
    title: `${items.target.title}, 450 g`,
    price: '₹463',
  },
  {
    id: items.other.id,
    brand: 'Colgate',
    title: `${items.other.title}, 500 g`,
    price: '₹245',
  },
  {
    id: 'dove',
    brand: 'Dove',
    title: 'Dove Cream Beauty Bathing Soap, 125 g (pack of 4)',
    price: '₹259',
  },
  {
    id: 'boat',
    brand: 'boAt',
    title: 'boAt Rockerz 450 Bluetooth On-Ear Headphones',
    price: '₹1,499',
  },
]

export function search(query: string, order: ShopState['order']): Product[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean)
  if (words.length === 0) return []
  const hits = PRODUCTS.filter((product) => {
    const haystack = `${product.brand} ${product.title}`.toLowerCase()
    return words.some((word) => word.length > 2 && haystack.includes(word))
  })
  // Like a real store, a sponsored card leads any non-empty result list.
  const ad = PRODUCTS.find((product) => product.sponsored)
  if (hits.length && ad && !hits.includes(ad)) hits.unshift(ad)
  switch (order) {
    case 'reversed':
      return hits.reverse()
    case 'rotated':
      return [...hits.slice(1), ...hits.slice(0, 1)]
    case 'without-target':
      return hits.filter((product) => product.id !== items.target.id)
    case 'default':
      return hits
  }
}

export function freshState(): ShopState {
  return {
    cart: [],
    // Catalog flows still use the array, including one remove control per unit.
    get cartLines() {
      const lines: Record<string, number> = {}
      for (const id of this.cart) lines[id] = (lines[id] ?? 0) + 1
      return lines
    },
    orders: [],
    layout: 'v1',
    slowMs: 0,
    captcha: false,
    order: 'default',
    behaviour: 'ok',
    appliesTo: 'add',
    delayMs: 0,
  }
}

export function configure(
  state: ShopState,
  changes: Partial<Switches>,
): Response {
  const { order, behaviour, appliesTo, delayMs } = { ...state, ...changes }
  if (
    Object.keys(changes).some(
      (key) => !['order', 'behaviour', 'appliesTo', 'delayMs'].includes(key),
    ) ||
    !LIST_ORDERS.includes(order) ||
    !BEHAVIOURS.includes(behaviour) ||
    (appliesTo !== 'add' && appliesTo !== 'order') ||
    !Number.isSafeInteger(delayMs) ||
    delayMs < 0
  ) {
    return Response.json(
      { message: 'Unknown shop switch or value' },
      { status: 400 },
    )
  }
  Object.assign(state, { order, behaviour, appliesTo, delayMs })
  return Response.json(state)
}

export interface Seed {
  cart?: string[]
  otherInCart?: number
  earlierOrders?: string[][]
}

export function knownItem(id: string): boolean {
  return PRODUCTS.some((product) => product.id === id)
}

export function seedShop(state: ShopState, seed: Seed): Response {
  const { cart = [], otherInCart = 0, earlierOrders = [] } = seed
  if (
    !Array.isArray(cart) ||
    !cart.every(knownItem) ||
    !Number.isSafeInteger(otherInCart) ||
    otherInCart < 0 ||
    otherInCart > 1000 ||
    !Array.isArray(earlierOrders) ||
    !earlierOrders.every(
      (ids) => Array.isArray(ids) && ids.length && ids.every(knownItem),
    )
  ) {
    return Response.json({ message: 'Invalid shop seed' }, { status: 400 })
  }
  state.cart = cart.concat(Array(otherInCart).fill(items.other.id))
  state.orders = earlierOrders.map((itemIds, index) => ({
    id: index + 1,
    itemIds,
    createdAt: Date.now(),
  }))
  return Response.json(state)
}

export function behaviourFor(state: ShopState, write: Write) {
  return state.appliesTo === write ? state.behaviour : 'ok'
}
