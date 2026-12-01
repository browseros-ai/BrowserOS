diff --git a/extensions/common/extension_features.cc b/extensions/common/extension_features.cc
index 0aa262591d6f288b6b1e7707a7fc70f833ac852b..c5ba1da13fee2b545f8e3e066534b02bb7ca4ba7 100644
--- a/extensions/common/extension_features.cc
+++ b/extensions/common/extension_features.cc
@@ -181,8 +181,11 @@ BASE_FEATURE(kExtensionsToolbarZeroState, base::FEATURE_DISABLED_BY_DEFAULT);
 
 BASE_FEATURE(kForceWebRequestProxyForTest, base::FEATURE_DISABLED_BY_DEFAULT);
 
+// BrowserOS launches .exe native hosts directly so closing the browser does not
+// leave orphaned cmd.exe and host processes behind. The
+// NativeHostsExecutablesLaunchDirectly policy still overrides this default.
 BASE_FEATURE(kLaunchWindowsNativeHostsDirectly,
-             base::FEATURE_DISABLED_BY_DEFAULT);
+             base::FEATURE_ENABLED_BY_DEFAULT);
 
 BASE_FEATURE(kSafeBrowsingCrxAllowlistAutoDisable,
              base::FEATURE_DISABLED_BY_DEFAULT);
