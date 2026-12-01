diff --git a/chrome/browser/browseros/core/browseros_prefs_unittest.cc b/chrome/browser/browseros/core/browseros_prefs_unittest.cc
new file mode 100644
index 0000000000000000000000000000000000000000..b0fe8f53f9f2701ee948d22222ff1c099ee6e23c
--- /dev/null
+++ b/chrome/browser/browseros/core/browseros_prefs_unittest.cc
@@ -0,0 +1,218 @@
+// Copyright 2026 The Chromium Authors
+// Use of this source code is governed by a BSD-style license that can be
+// found in the LICENSE file.
+
+#include "chrome/browser/browseros/core/browseros_prefs.h"
+
+#include "base/test/scoped_command_line.h"
+#include "build/build_config.h"
+#include "chrome/browser/browseros/buildflags.h"
+#include "chrome/browser/browseros/core/browseros_product.h"
+#include "chrome/browser/browseros/core/browseros_switches.h"
+#include "chrome/common/pref_names.h"
+#include "components/bookmarks/browser/bookmark_utils.h"
+#include "components/bookmarks/common/bookmark_pref_names.h"
+#include "components/pref_registry/pref_registry_syncable.h"
+#include "components/sync_preferences/testing_pref_service_syncable.h"
+#include "testing/gtest/include/gtest/gtest.h"
+
+#if BUILDFLAG(IS_LINUX)
+#include "ui/color/system_theme.h"
+#endif
+
+namespace browseros {
+namespace {
+
+void RegisterPrefs(sync_preferences::TestingPrefServiceSyncable* pref_service) {
+  bookmarks::RegisterProfilePrefs(pref_service->registry());
+  RegisterProfilePrefs(pref_service->registry());
+}
+
+constexpr char kDefaultThemeId[] = "";
+constexpr char kUserColorThemeId[] = "user_color_theme_id";
+
+// Mirrors the subset of ThemeService::RegisterProfilePrefs that
+// SyncDefaultTheme reads and writes.
+void RegisterThemePrefs(
+    sync_preferences::TestingPrefServiceSyncable* pref_service) {
+  pref_service->registry()->RegisterIntegerPref(::prefs::kUserColor, 0);
+  pref_service->registry()->RegisterStringPref(::prefs::kCurrentThemeID,
+                                               kDefaultThemeId);
+  pref_service->registry()->RegisterIntegerPref(::prefs::kBrowserColorVariant,
+                                                0);
+#if BUILDFLAG(IS_LINUX)
+  pref_service->registry()->RegisterIntegerPref(
+      ::prefs::kSystemTheme, static_cast<int>(ui::SystemTheme::kGtk));
+#endif
+}
+
+#if BUILDFLAG(BROWSEROS_ALLOW_RUNTIME_PRODUCT_OVERRIDE)
+void SetProductOverride(base::test::ScopedCommandLine* scoped_command_line,
+                        Product product) {
+  scoped_command_line->GetProcessCommandLine()->AppendSwitchASCII(
+      kBrowserOSProduct, product == Product::kBrowserClaw
+                             ? kBrowserClawProductValue
+                             : kBrowserOSProductValue);
+}
+#endif  // BUILDFLAG(BROWSEROS_ALLOW_RUNTIME_PRODUCT_OVERRIDE)
+
+TEST(BrowserOSPrefsTest, ShowTabGroupsInBookmarkBarDefaultMatchesBakedProduct) {
+  sync_preferences::TestingPrefServiceSyncable pref_service;
+  RegisterPrefs(&pref_service);
+
+  EXPECT_EQ(!IsBrowserClawProduct(),
+            pref_service.GetBoolean(prefs::kShowTabGroupsInBookmarkBar));
+}
+
+#if BUILDFLAG(BROWSEROS_ALLOW_RUNTIME_PRODUCT_OVERRIDE)
+TEST(BrowserOSPrefsTest, BrowserClawDefaultsToHidingTabGroupsInBookmarkBar) {
+  base::test::ScopedCommandLine scoped_command_line;
+  SetProductOverride(&scoped_command_line, Product::kBrowserClaw);
+  sync_preferences::TestingPrefServiceSyncable pref_service;
+  RegisterPrefs(&pref_service);
+
+  EXPECT_FALSE(pref_service.GetBoolean(prefs::kShowTabGroupsInBookmarkBar));
+}
+
+TEST(BrowserOSPrefsTest, BrowserOSDefaultsToShowingTabGroupsInBookmarkBar) {
+  base::test::ScopedCommandLine scoped_command_line;
+  SetProductOverride(&scoped_command_line, Product::kBrowserOS);
+  sync_preferences::TestingPrefServiceSyncable pref_service;
+  RegisterPrefs(&pref_service);
+
+  EXPECT_TRUE(pref_service.GetBoolean(prefs::kShowTabGroupsInBookmarkBar));
+}
+#endif  // BUILDFLAG(BROWSEROS_ALLOW_RUNTIME_PRODUCT_OVERRIDE)
+
+TEST(BrowserOSPrefsTest,
+     SyncShowTabGroupsInBookmarkBarPrefAppliesBrowserOSDefault) {
+  sync_preferences::TestingPrefServiceSyncable pref_service;
+  RegisterPrefs(&pref_service);
+  pref_service.SetBoolean(prefs::kShowTabGroupsInBookmarkBar, false);
+
+  ASSERT_TRUE(pref_service
+                  .FindPreference(bookmarks::prefs::kShowTabGroupsInBookmarkBar)
+                  ->IsDefaultValue());
+  SyncShowTabGroupsInBookmarkBarPref(&pref_service);
+
+  EXPECT_FALSE(
+      pref_service.GetBoolean(bookmarks::prefs::kShowTabGroupsInBookmarkBar));
+}
+
+TEST(BrowserOSPrefsTest,
+     SyncShowTabGroupsInBookmarkBarPrefPreservesUserOverride) {
+  sync_preferences::TestingPrefServiceSyncable pref_service;
+  RegisterPrefs(&pref_service);
+  pref_service.SetBoolean(prefs::kShowTabGroupsInBookmarkBar, true);
+  pref_service.SetBoolean(bookmarks::prefs::kShowTabGroupsInBookmarkBar, false);
+
+  ASSERT_FALSE(
+      pref_service
+          .FindPreference(bookmarks::prefs::kShowTabGroupsInBookmarkBar)
+          ->IsDefaultValue());
+  SyncShowTabGroupsInBookmarkBarPref(&pref_service);
+
+  EXPECT_FALSE(
+      pref_service.GetBoolean(bookmarks::prefs::kShowTabGroupsInBookmarkBar));
+}
+
+TEST(BrowserOSPrefsTest,
+     SyncShowTabGroupsInBookmarkBarPrefLeavesMatchingDefaultUntouched) {
+  sync_preferences::TestingPrefServiceSyncable pref_service;
+  RegisterPrefs(&pref_service);
+  pref_service.SetBoolean(prefs::kShowTabGroupsInBookmarkBar, true);
+
+  const PrefService::Preference* upstream_pref = pref_service.FindPreference(
+      bookmarks::prefs::kShowTabGroupsInBookmarkBar);
+  ASSERT_TRUE(upstream_pref->IsDefaultValue());
+  ASSERT_TRUE(
+      pref_service.GetBoolean(bookmarks::prefs::kShowTabGroupsInBookmarkBar));
+
+  SyncShowTabGroupsInBookmarkBarPref(&pref_service);
+
+  EXPECT_TRUE(upstream_pref->IsDefaultValue());
+  EXPECT_TRUE(
+      pref_service.GetBoolean(bookmarks::prefs::kShowTabGroupsInBookmarkBar));
+}
+
+TEST(BrowserOSPrefsTest,
+     ApplyShowTabGroupsInBookmarkBarPrefUpdatesUpstreamPref) {
+  sync_preferences::TestingPrefServiceSyncable pref_service;
+  RegisterPrefs(&pref_service);
+
+  pref_service.SetBoolean(prefs::kShowTabGroupsInBookmarkBar, false);
+  ApplyShowTabGroupsInBookmarkBarPref(&pref_service);
+  EXPECT_FALSE(
+      pref_service.GetBoolean(bookmarks::prefs::kShowTabGroupsInBookmarkBar));
+
+  pref_service.SetBoolean(prefs::kShowTabGroupsInBookmarkBar, true);
+  ApplyShowTabGroupsInBookmarkBarPref(&pref_service);
+  EXPECT_TRUE(
+      pref_service.GetBoolean(bookmarks::prefs::kShowTabGroupsInBookmarkBar));
+}
+
+TEST(BrowserOSPrefsTest, SyncDefaultThemeSeedsUserColorOnFreshProfile) {
+  sync_preferences::TestingPrefServiceSyncable pref_service;
+  RegisterThemePrefs(&pref_service);
+
+  SyncDefaultTheme(&pref_service);
+
+  EXPECT_FALSE(pref_service.FindPreference(::prefs::kUserColor)
+                   ->IsDefaultValue());
+  EXPECT_EQ(kUserColorThemeId,
+            pref_service.GetString(::prefs::kCurrentThemeID));
+}
+
+TEST(BrowserOSPrefsTest, SyncDefaultThemeKeepsChosenUserColor) {
+  sync_preferences::TestingPrefServiceSyncable pref_service;
+  RegisterThemePrefs(&pref_service);
+  pref_service.SetInteger(::prefs::kUserColor, 0x112233);
+  pref_service.SetString(::prefs::kCurrentThemeID, kUserColorThemeId);
+
+  SyncDefaultTheme(&pref_service);
+
+  EXPECT_EQ(0x112233, pref_service.GetInteger(::prefs::kUserColor));
+}
+
+#if BUILDFLAG(IS_LINUX)
+TEST(BrowserOSPrefsTest, SyncDefaultThemeKeepsChosenGtkTheme) {
+  sync_preferences::TestingPrefServiceSyncable pref_service;
+  RegisterThemePrefs(&pref_service);
+  pref_service.SetInteger(::prefs::kSystemTheme,
+                          static_cast<int>(ui::SystemTheme::kGtk));
+
+  SyncDefaultTheme(&pref_service);
+
+  EXPECT_TRUE(pref_service.FindPreference(::prefs::kUserColor)
+                  ->IsDefaultValue());
+  EXPECT_EQ(kDefaultThemeId, pref_service.GetString(::prefs::kCurrentThemeID));
+}
+
+TEST(BrowserOSPrefsTest, SyncDefaultThemeKeepsChosenQtTheme) {
+  sync_preferences::TestingPrefServiceSyncable pref_service;
+  RegisterThemePrefs(&pref_service);
+  pref_service.SetInteger(::prefs::kSystemTheme,
+                          static_cast<int>(ui::SystemTheme::kQt));
+
+  SyncDefaultTheme(&pref_service);
+
+  EXPECT_TRUE(pref_service.FindPreference(::prefs::kUserColor)
+                  ->IsDefaultValue());
+  EXPECT_EQ(kDefaultThemeId, pref_service.GetString(::prefs::kCurrentThemeID));
+}
+
+TEST(BrowserOSPrefsTest, SyncDefaultThemeSeedsAfterResetToClassic) {
+  sync_preferences::TestingPrefServiceSyncable pref_service;
+  RegisterThemePrefs(&pref_service);
+  pref_service.SetInteger(::prefs::kSystemTheme,
+                          static_cast<int>(ui::SystemTheme::kDefault));
+
+  SyncDefaultTheme(&pref_service);
+
+  EXPECT_EQ(kUserColorThemeId,
+            pref_service.GetString(::prefs::kCurrentThemeID));
+}
+#endif  // BUILDFLAG(IS_LINUX)
+
+}  // namespace
+}  // namespace browseros
