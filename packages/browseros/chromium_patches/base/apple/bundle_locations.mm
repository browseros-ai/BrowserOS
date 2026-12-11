diff --git a/base/apple/bundle_locations.mm b/base/apple/bundle_locations.mm
index 30555e044e8b1a9f26a7b557b671b4b979cbd69c..5ad3ae2eac306d46b129090eb89d7aeb2cb732ff 100644
--- a/base/apple/bundle_locations.mm
+++ b/base/apple/bundle_locations.mm
@@ -4,8 +4,12 @@
 
 #include "base/apple/bundle_locations.h"
 
+#include <string>
+
 #include "base/apple/foundation_util.h"
 #include "base/check.h"
+#include "base/debug/crash_logging.h"
+#include "base/logging.h"
 #include "base/strings/sys_string_conversions.h"
 
 namespace base::apple {
@@ -71,7 +75,17 @@ FilePath FrameworkBundlePath() {
   }
 
   NSBundle* bundle = [NSBundle bundleWithURL:apple::FilePathToNSURL(file_path)];
-  CHECK(bundle) << "Failed to load the bundle at " << file_path.value();
+  if (!bundle) {
+    // Official builds drop CHECK messages, so a sandboxed or otherwise
+    // restricted launch traps with no path. Name the bundle on stderr and in
+    // a crash key before crashing.
+    const std::string message =
+        "Failed to load the bundle at " + file_path.value();
+    RAW_LOG(ERROR, message.c_str());
+    SCOPED_CRASH_KEY_STRING1024("bundle", "unloadable_path",
+                                file_path.value());
+    CHECK(bundle) << message;
+  }
 
   return bundle;
 }
