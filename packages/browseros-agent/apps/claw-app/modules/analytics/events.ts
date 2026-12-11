/**
 * @license
 * Copyright 2025 BrowserOS
 * SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * The cockpit's event catalog. Events are metadata about which screens
 * and controls get used; they never carry user content (no urls,
 * titles, prompts, tool i/o). `track` only accepts scalar properties.
 * ultrafast events never carry a licence key, an email, an amount or
 * cancellation feedback.
 */

import { capture, isCapturing } from './posthog'

export const AnalyticsEvent = {
  AppOpened: 'app_opened',
  AuditViewed: 'audit_viewed',
  ReplayViewed: 'replay_viewed',
  TaskDetailViewed: 'task_detail_viewed',
  OptOutToggled: 'analytics_opt_out_toggled',
  OnboardingVideoPlayed: 'onboarding_video_played',
  OnboardingVideoPaused: 'onboarding_video_paused',
  OnboardingVideoResumed: 'onboarding_video_resumed',
  OnboardingVideoCompleted: 'onboarding_video_completed',
  OnboardingTaskCopied: 'onboarding_task_copied',
  OnboardingLinkClicked: 'onboarding_link_clicked',
  ProductHuntBannerShown: 'product_hunt_banner_shown',
  ProductHuntBannerClicked: 'product_hunt_banner_clicked',
  ProductHuntBannerDismissed: 'product_hunt_banner_dismissed',
  FeedbackInviteShown: 'feedback_invite_shown',
  FeedbackInviteClicked: 'feedback_invite_clicked',
  FeedbackInviteDismissed: 'feedback_invite_dismissed',
  InstallGuideOpened: 'install_guide_opened',
  InstallGuideDownloadClicked: 'install_guide_download_clicked',
  ManualSetupOpened: 'manual_setup_opened',
  ManualSetupCommandCopied: 'manual_setup_command_copied',
  UltrafastBannerClicked: 'ultrafast_banner_clicked',
  HumanHelpToggled: 'human_help_toggled',
  ProPageViewed: 'pro_page_viewed',
  ProPageLeft: 'pro_page_left',
  ProNavClicked: 'pro_nav_clicked',
  ProTourOpened: 'pro_tour_opened',
  ProQuestionOpened: 'pro_question_opened',
  ProCheckoutStarted: 'pro_checkout_started',
  ProCheckoutCompleted: 'pro_checkout_completed',
  ProCheckoutAbandoned: 'pro_checkout_abandoned',
  ProCheckoutRefused: 'pro_checkout_refused',
  ProCancelConfirmed: 'pro_cancel_confirmed',
  ProResumed: 'pro_resumed',
  ProBillingOpened: 'pro_billing_opened',
  ProKeyDialogOpened: 'pro_key_dialog_opened',
  ProKeyActivated: 'pro_key_activated',
  ProKeyActivationFailed: 'pro_key_activation_failed',
  ProComputerRemoved: 'pro_computer_removed',
  ProComputerRenamed: 'pro_computer_renamed',
  ProKeyReset: 'pro_key_reset',
  SkillFromTaskCtaShown: 'skill_from_task_cta_shown',
  SkillFromTaskClicked: 'skill_from_task_clicked',
  SkillDraftGenerated: 'skill_draft_generated',
  SkillDraftFailed: 'skill_draft_failed',
  SkillFromTaskSaved: 'skill_from_task_saved',
  SkillDraftDiscarded: 'skill_draft_discarded',
  SkillUpgradeSeen: 'skill_upgrade_seen',
  UltrafastNudgeShown: 'ultrafast_nudge_shown',
  UltrafastNudgeClicked: 'ultrafast_nudge_clicked',
  SkillMakeConfirmed: 'skill_make_confirmed',
  SkillMakeDismissed: 'skill_make_dismissed',
  FreeMakeSkillDialogShown: 'free_make_skill_dialog_shown',
  FreeMakeSkillPhraseCopied: 'free_make_skill_phrase_copied',
  SkillCopied: 'skill_copied',
  SkillPageViewed: 'skill_page_viewed',
  UltrafastDetailsOpened: 'ultrafast_details_opened',
  ProPeriodSelected: 'pro_period_selected',
  TrialBarShown: 'ultrafast_trial_bar_shown',
  TrialBarDismissed: 'ultrafast_trial_bar_dismissed',
  TrialTagShown: 'ultrafast_trial_tag_shown',
  TrialStartClicked: 'ultrafast_trial_start_clicked',
  TrialUnavailableShown: 'ultrafast_trial_unavailable_shown',
  TrialStarted: 'ultrafast_trial_started',
  TrialDaysLeftViewed: 'ultrafast_trial_days_left_viewed',
  TrialEndingBarShown: 'ultrafast_trial_ending_bar_shown',
  TrialEndingBarClicked: 'ultrafast_trial_ending_bar_clicked',
  TrialEndingBarDismissed: 'ultrafast_trial_ending_bar_dismissed',
  TrialCancelOpened: 'ultrafast_trial_cancel_opened',
  TrialCancelConfirmed: 'ultrafast_trial_cancel_confirmed',
  TrialKept: 'ultrafast_trial_kept',
  TrialConverted: 'ultrafast_trial_converted',
  TrialPaymentFailed: 'ultrafast_trial_payment_failed',
  TrialEnded: 'ultrafast_trial_ended',
} as const

export type AnalyticsEventName =
  (typeof AnalyticsEvent)[keyof typeof AnalyticsEvent]

export function track(
  event: AnalyticsEventName,
  properties?: Record<string, boolean | number | string>,
): void {
  capture(event, properties)
}

const trackedThisSession = new Set<AnalyticsEventName>()

/**
 * For "shown" events on surfaces that re-render or remount: the first call in
 * this page load that can actually be sent sends the event, later ones do
 * nothing. Before PostHog is ready the call is not counted, so the caller's
 * retry once it is ready still goes out.
 */
export function trackOncePerSession(
  event: AnalyticsEventName,
  properties?: Record<string, boolean | number | string>,
): void {
  if (trackedThisSession.has(event) || !isCapturing()) return
  trackedThisSession.add(event)
  capture(event, properties)
}

/**
 * Maps a cockpit route to its view event. The audit table, a task
 * detail, a replay and the ultrafast page are the surfaces we care about;
 * the home and mcp routes are covered by `app_opened`.
 */
export function screenEventForPath(path: string): AnalyticsEventName | null {
  if (path === '/audit') return AnalyticsEvent.AuditViewed
  if (path === '/pro') return AnalyticsEvent.ProPageViewed
  if (/^\/audit\/[^/]+\/replay$/.test(path)) return AnalyticsEvent.ReplayViewed
  if (/^\/audit\/[^/]+$/.test(path)) return AnalyticsEvent.TaskDetailViewed
  return null
}
