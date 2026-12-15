/**
 * @license
 * Copyright 2026 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

import { ChevronDown } from 'lucide-react'
import { useState } from 'react'
import { Navigate } from 'react-router'
import { UltrafastWordmark } from '@/components/audit/UltrafastMarks'
import { Page } from '@/components/layout/Page'
import { PageHeader } from '@/components/layout/PageHeader'
import { Card } from '@/components/motion/card'
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleIndicator,
  CollapsibleTrigger,
} from '@/components/motion/collapsible'
import { CancelProDialog } from '@/components/pro/CancelProDialog'
import { KeySection } from '@/components/pro/KeySection'
import {
  StepRacePicture,
  UltrafastPicture,
} from '@/components/pro/UltrafastPictures'
import { UltrafastTour } from '@/components/pro/UltrafastTour'
import { UseKeyDialog } from '@/components/pro/UseKeyDialog'
import { Skeleton } from '@/components/ui/skeleton'
import { cn } from '@/lib/utils'
import { AnalyticsEvent, track } from '@/modules/analytics/events'
import {
  isCardTrial,
  monthlyTrialDays,
  promisedTrialDays,
  TRIAL_ENDING_DAYS,
  trialDaysLeft,
  trialEndFrom,
  trialOfferDays,
} from '@/modules/plan/trial.helpers'
import { PlanPanel } from './PlanPanel'
import { BuyButton, PricePanel } from './PricePanel'
import { useProData } from './pro.data'
import {
  apiErrorMessage,
  type BillingPeriod,
  formatDate,
  formatPrice,
  isPro,
  keyHasEnded,
  PLAN_UNCHECKED,
  type ProPrices,
  pickPeriod,
  ULTRAFAST_STEPS,
  type UltrafastStep,
} from './pro.helpers'
import { useProVisit } from './pro.hooks'
import { SavingsHero } from './SavingsHero'

const DAY_MS = 86_400_000
/** The days bar's length when the price list can't say. */
const DEFAULT_TRIAL_DAYS = 7

const TITLE = (
  <>
    <em className="text-accent-ink">ultrafast</em>
  </>
)

/**
 * Everything about Pro in one place. Every state follows one rule: a plain
 * hero with no panel, only the feature tiles are boxes, and the questions are
 * a plain list.
 */
export function Pro() {
  const { plan, pricing, prices, planKey, savings, checkout, portal } =
    useProData()
  const [wantedPeriod, setWantedPeriod] = useState<BillingPeriod>('month')
  const [keyDialogOpen, setKeyDialogOpen] = useState(false)
  const [keyDialogOpens, setKeyDialogOpens] = useState(0)
  const [cancelOpen, setCancelOpen] = useState(false)
  const [tourAt, setTourAt] = useState<number | null>(null)
  const [tourOpens, setTourOpens] = useState(0)
  const noteVisit = useProVisit(plan.isSuccess)
  // Show me how, on a feature box or the savings hero, opens the tour at that feature.
  const showMe = (step: number, source: 'feature_tile' | 'savings_hero') => {
    setTourOpens((count) => count + 1)
    setTourAt(step)
    noteVisit('tour')
    track(AnalyticsEvent.ProTourOpened, { step, source })
  }
  const openQuestion = (question: string) => {
    noteVisit('question')
    track(AnalyticsEvent.ProQuestionOpened, { question })
  }

  if (plan.isPending) {
    return (
      <Page>
        <PageHeader title={TITLE} />
        <Skeleton className="h-80 w-full rounded-2xl" />
      </Page>
    )
  }
  if (plan.isError) {
    return (
      <Page>
        <PageHeader title={TITLE} />
        <p role="alert" className="text-[14.5px] text-ink-2">
          {apiErrorMessage(plan.error) ?? PLAN_UNCHECKED}
        </p>
      </Page>
    )
  }
  if (!plan.data.available) return <Navigate to="/" replace />

  const current = plan.data
  const pro = isPro(current)
  const ended = keyHasEnded(current)
  const period = prices ? pickPeriod(prices, wantedPeriod) : wantedPeriod
  const idle = checkout.phase !== 'waiting' && checkout.phase !== 'confirming'
  const offeredDays = trialOfferDays(current, pricing.data)
  const trialDays = promisedTrialDays(offeredDays, checkout)
  const trial = trialDays > 0 && period === 'month'

  const buy = () => {
    const price = prices?.[period]
    if (!prices || !price) return
    noteVisit('buy')
    if (trial) {
      track(AnalyticsEvent.TrialStartClicked, { source: 'plan_picker' })
    }
    checkout.start({
      plan: prices.plan,
      interval: price.interval,
      offeredTrialDays: period === 'month' ? offeredDays : 0,
    })
  }
  const pickPeriodAndTrack = (next: BillingPeriod) => {
    setWantedPeriod(next)
    noteVisit('period')
    track(AnalyticsEvent.ProPeriodSelected, {
      interval: next,
      trial_offered: next === 'month' && trialDays > 0,
    })
  }
  const openCancel = () => {
    setCancelOpen(true)
    const daysLeft = trialDaysLeft(current, Date.now())
    if (daysLeft !== null) {
      track(AnalyticsEvent.TrialCancelOpened, { days_left: daysLeft })
    }
  }

  return (
    <Page className="gap-12 md:gap-16">
      {pro ? (
        <>
          <PageHeader title={TITLE} />
          <SavingsHero
            savings={savings}
            onShowMe={() => showMe(0, 'savings_hero')}
          />
          <PlanPanel
            plan={current}
            portal={portal}
            onCancel={openCancel}
            monthlyPrice={prices?.month ? formatPrice(prices.month) : undefined}
            trialLength={monthlyTrialDays(pricing.data) || DEFAULT_TRIAL_DAYS}
          />
          {current.onKey ? <KeySection planKey={planKey} /> : null}
          <FeatureTiles onShowMe={(step) => showMe(step, 'feature_tile')} />
        </>
      ) : (
        <>
          <section
            aria-label="Get ultrafast"
            className="grid items-center gap-4 lg:grid-cols-2 lg:gap-12"
          >
            <div className="flex min-w-0 flex-col items-start gap-3.5">
              <PageHeader title={TITLE} />
              <p className="max-w-[20ch] font-extrabold text-[28px] text-cyanotype-ink leading-[1.12] tracking-[-0.03em] md:text-[34px]">
                The pro plan to <span className="text-primary">get more</span>{' '}
                out of BrowserOS neo.
              </p>
              <div
                aria-live="polite"
                className="mt-3.5 flex w-full flex-col items-start gap-4"
              >
                <PricePanel
                  plan={current}
                  pricing={pricing}
                  prices={prices}
                  trialDays={trialDays}
                  offeredTrialDays={offeredDays}
                  period={period}
                  onPeriodChange={pickPeriodAndTrack}
                  checkout={checkout}
                  onBuy={buy}
                  onUseKey={() => {
                    setKeyDialogOpens((count) => count + 1)
                    setKeyDialogOpen(true)
                    track(AnalyticsEvent.ProKeyDialogOpened)
                  }}
                />
              </div>
            </div>
            <div className="relative isolate min-w-0 py-4 before:pointer-events-none before:absolute before:inset-x-0 before:-inset-y-6 before:-z-10 before:bg-[radial-gradient(closest-side,var(--color-accent-tint),transparent)] sm:px-2 sm:py-7 lg:before:-inset-x-6 lg:before:-inset-y-10">
              <StepRacePicture large />
            </div>
          </section>
          <FeatureTiles onShowMe={(step) => showMe(step, 'feature_tile')} />
          {idle && prices ? (
            <section
              aria-label="Get ultrafast again"
              className="flex flex-wrap items-center justify-between gap-x-6 gap-y-4"
            >
              <h2 className="font-extrabold text-[22px] text-cyanotype-ink tracking-[-0.025em] md:text-[26px]">
                {ended
                  ? 'Turn ultrafast back on'
                  : trial
                    ? `Try ultrafast free for ${trialDays} days`
                    : 'Make your agents ultrafast'}
              </h2>
              <BuyButton
                isStarting={checkout.isStarting}
                ended={ended}
                trial={trial}
                onBuy={buy}
              />
            </section>
          ) : null}
        </>
      )}
      <ProQuestions
        prices={prices}
        on={pro}
        nextPayment={current.status === 'active' ? current.periodEnd : null}
        offeredTrialDays={trial ? trialDays : 0}
        trialEndsAt={
          isCardTrial(current) ? (current.trialEndsAt ?? null) : null
        }
        trialCancelled={current.status === 'ending'}
        onOpen={openQuestion}
      />

      <UseKeyDialog
        key={keyDialogOpens}
        open={keyDialogOpen}
        onClose={() => setKeyDialogOpen(false)}
        onGetProAgain={buy}
      />
      {pro ? (
        <CancelProDialog
          plan={current}
          open={cancelOpen}
          onOpenChange={setCancelOpen}
        />
      ) : null}
      <UltrafastTour
        key={`tour-${tourOpens}`}
        open={checkout.welcoming || tourAt !== null}
        startAt={tourAt ?? 0}
        welcome={checkout.welcoming}
        on={pro}
        onClose={() => {
          if (checkout.welcoming) checkout.closeWelcome()
          setTourAt(null)
        }}
      />
    </Page>
  )
}

// ---------------------------------------------------------------------------

/**
 * What ultrafast adds, one box each, the same before and after signup: a
 * headline and a picture. Show me how opens the tour at that feature, where the
 * line explaining it sits beside the same picture.
 */
function FeatureTiles({ onShowMe }: { onShowMe: (step: number) => void }) {
  const [first, ...rest] = ULTRAFAST_STEPS.map((step, index) => (
    <FeatureTile
      key={step.name}
      step={step}
      index={index}
      onShowMe={onShowMe}
    />
  ))
  return (
    <section
      aria-labelledby="ultrafast-features"
      className="flex flex-col gap-3.5"
    >
      <div className="flex flex-col gap-0.5">
        <h2
          id="ultrafast-features"
          className="font-bold text-[19px] text-cyanotype-ink tracking-[-0.015em]"
        >
          What’s in ultrafast
        </h2>
        <p className="text-[19px] text-ink-2 leading-[1.3]">
          <UltrafastWordmark /> is the new pro plan on BrowserOS, with three
          benefits.
        </p>
      </div>
      <div className="flex flex-col gap-4">
        {first}
        {/* From md up the lower boxes share two rows, header and picture (each
            box is a subgrid of them), so both headers take the taller one's
            height and both pictures start on one line however the titles wrap.
            Show me how sits at the foot of the header, so it lines up too. */}
        <div className="grid gap-4 md:grid-cols-2 md:grid-rows-[auto_1fr] md:gap-y-0">
          {rest}
        </div>
      </div>
    </section>
  )
}

/** One feature: its headline and Show me how, over its picture. The first is wide. */
function FeatureTile({
  step,
  index,
  onShowMe,
}: {
  step: UltrafastStep
  index: number
  onShowMe: (step: number) => void
}) {
  const wide = index === 0
  return (
    <Card
      className={cn(
        'gap-0 overflow-hidden border-border-2 bg-card p-0 shadow-card',
        wide
          ? 'lg:grid lg:grid-cols-[minmax(0,0.9fr)_minmax(0,1.1fr)]'
          : 'md:row-span-2 md:grid md:grid-rows-subgrid',
      )}
    >
      <div
        className={cn(
          'flex flex-col items-start gap-3.5 px-6 pt-[22px] pb-5',
          wide && 'lg:justify-center',
        )}
      >
        <h3 className="flex items-center gap-2.5 font-bold text-[19px] text-cyanotype-ink leading-[1.2] tracking-[-0.015em]">
          <step.icon aria-hidden className="size-5 shrink-0 text-primary" />
          {step.title}
        </h3>
        <button
          type="button"
          aria-label={`Show me how, ${step.name}`}
          onClick={() => onShowMe(index)}
          className={cn(
            'rounded-sm font-semibold text-[14px] text-accent-ink underline-offset-4 outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring',
            !wide && 'md:mt-auto',
          )}
        >
          Show me how
        </button>
      </div>
      <div
        className={cn(
          'flex-1 border-border-2 border-t bg-accent-tint px-6 py-5',
          wide && 'lg:flex lg:items-center lg:border-t-0 lg:border-l',
        )}
      >
        <UltrafastPicture step={index} />
      </div>
    </Card>
  )
}

function ProQuestions({
  prices,
  on,
  nextPayment,
  offeredTrialDays,
  trialEndsAt,
  trialCancelled,
  onOpen,
}: {
  prices: ProPrices | null
  on: boolean
  nextPayment: number | null
  /** The free trial a checkout here would start with, or 0. */
  offeredTrialDays: number
  /** When this computer's card trial ends, while one is on. */
  trialEndsAt: number | null
  trialCancelled: boolean
  /** Called with the question's short id when it is opened. */
  onOpen: (question: string) => void
}) {
  const yearly = prices?.year ? ', or each year if you pay yearly' : ''
  const offeredEnd =
    offeredTrialDays > 0 ? trialEndFrom(Date.now(), offeredTrialDays) : null
  const trialEnd = trialEndsAt ?? offeredEnd
  const charged =
    trialEndsAt !== null
      ? trialCancelled
        ? `You won’t be charged. Your trial ends on ${formatDate(trialEndsAt)}.`
        : `On ${formatDate(trialEndsAt)}, when your free trial ends. Cancel before then and you won’t be charged.`
      : nextPayment !== null
        ? `Next on ${formatDate(nextPayment)}. Stripe emails you a receipt each time.`
        : on
          ? null
          : offeredEnd !== null
            ? `On ${formatDate(offeredEnd)}, after your ${offeredTrialDays} free days, then on the same date each month. Cancel before then and you won’t be charged.`
            : `Today, then on the same date each month${yearly}.`
  const questions = [
    ...(charged
      ? [{ id: 'when_charged', q: 'When am I charged?', a: charged }]
      : []),
    ...(offeredEnd !== null
      ? [
          {
            id: 'why_card',
            q: 'Why do you need my card for a free trial?',
            a: `So ultrafast keeps going after the trial without a gap. Stripe holds the card, and we email you on ${formatDate(offeredEnd - TRIAL_ENDING_DAYS * DAY_MS)}, ${TRIAL_ENDING_DAYS} days before the first charge.`,
          },
        ]
      : []),
    {
      id: 'cancel',
      q: 'What if I cancel?',
      a:
        trialEnd !== null
          ? `During the free trial, ultrafast stays on until ${formatDate(trialEnd)} and you aren’t charged. After that, it stays on until your paid time ends.`
          : 'ultrafast stays on until your paid time ends. Your skills keep working, with your agent at normal speed.',
    },
    {
      id: 'what_it_pays_for',
      q: 'What does my plan pay for?',
      a: 'ultrafast on up to 5 computers, and long-term development of BrowserOS core features.',
    },
    {
      id: 'changes_sites',
      q: 'Does neo change sites without asking?',
      a: 'No. For skills that change a site, like adding to a cart, you choose how they run. Your agent asks you first.',
    },
    ...(on
      ? [
          {
            id: 'new_computer',
            q: 'New computer, or reinstalled neo?',
            a: 'Choose Use a licence key and paste your key.',
          },
        ]
      : []),
    {
      id: 'more_computers',
      q: 'More than one computer?',
      a: on
        ? 'Yes, up to 5 with one key. They’re listed above.'
        : 'Yes, up to 5 with one key.',
    },
    ...(on
      ? []
      : [
          {
            id: 'who_sees_card',
            q: 'Who sees my card?',
            a: 'Only Stripe. neo never sees or stores it.',
          },
        ]),
  ]
  return (
    <section
      aria-labelledby="ultrafast-questions"
      className="flex flex-col gap-3.5"
    >
      <h2
        id="ultrafast-questions"
        className="font-bold text-[19px] text-cyanotype-ink tracking-[-0.015em]"
      >
        Questions
      </h2>
      <div className="flex flex-col divide-y divide-border-2 border-border-2 border-y">
        {questions.map(({ id, q, a }) => (
          <Collapsible
            key={id}
            onOpenChange={(open) => {
              if (open) onOpen(id)
            }}
          >
            <CollapsibleTrigger className="flex w-full items-center justify-between gap-3 py-[18px] text-left font-semibold text-[15px] text-cyanotype-ink outline-none focus-visible:ring-2 focus-visible:ring-ring">
              {q}
              <CollapsibleIndicator>
                <ChevronDown aria-hidden className="size-4 text-ink-3" />
              </CollapsibleIndicator>
            </CollapsibleTrigger>
            <CollapsibleContent contentClassName="pb-[18px]">
              <p className="max-w-[70ch] text-[14.5px] text-ink-2">{a}</p>
            </CollapsibleContent>
          </Collapsible>
        ))}
      </div>
    </section>
  )
}
