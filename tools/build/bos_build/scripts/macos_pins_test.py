import os
import unittest
from unittest import mock

from ..release.feeds.render import render_update_manifest
from .macos_pins import main


class MacOSPinTest(unittest.TestCase):
    def setUp(self):
        env = mock.patch.dict(
            os.environ,
            {
                "PRODUCTS": "browseros",
                "ARCH": "universal",
                "RESOURCE_MODE": "",
                "DIRECT_DISPATCH": "true",
                "BROWSEROS_SERVER_RESOURCE_VERSION": "1.2.3",
                "BROWSERCLAW_SERVER_RESOURCE_VERSION": "1.2.3",
                "BUNDLED_PRODUCT_EXTENSION_VERSION": "2.3.4.5",
                "ONBOARDING_RESOURCE_VERSION": "3.4.5",
            },
            clear=True,
        )
        env.start()
        self.addCleanup(env.stop)
        head = mock.patch("requests.head")
        self.head = head.start()
        self.addCleanup(head.stop)
        self.head.return_value.status_code = 200
        self.head.return_value.headers = {"Content-Length": "123"}

    def test_invalid_pins_stop_before_network(self):
        for override in (
            {"PRODUCTS": "all"},
            {"BROWSEROS_SERVER_RESOURCE_VERSION": ""},
            {"BROWSEROS_SERVER_RESOURCE_VERSION": "latest"},
            {"BROWSEROS_SERVER_RESOURCE_VERSION": "01.2.3"},
            {"BUNDLED_PRODUCT_EXTENSION_VERSION": "0.0.0.0"},
            {"BUNDLED_PRODUCT_EXTENSION_VERSION": "1.2.65536.4"},
            {"BUNDLED_PRODUCT_EXTENSION_VERSION": "1.2.3"},
            {"ONBOARDING_RESOURCE_VERSION": "1.2.3\n"},
            {"ONBOARDING_RESOURCE_VERSION": "../bad"},
            {"ONBOARDING_RESOURCE_VERSION": "", "ARCH": "arm64"},
        ):
            with self.subTest(override=override), mock.patch.dict(os.environ, override):
                with self.assertRaises(ValueError):
                    main()
        self.head.assert_not_called()

    def test_unpinned_dispatches(self):
        for key in list(os.environ):
            if key.endswith("_VERSION"):
                os.environ[key] = ""
        with self.assertRaises(ValueError):
            main()
        with mock.patch.dict(os.environ, RESOURCE_MODE="source"):
            main()
        with mock.patch.dict(os.environ, ARCH="arm64", PRODUCTS="all"):
            main()
        self.head.assert_not_called()

    def test_reusable_lanes_use_their_own_component_releases(self):
        for product in ("browseros", "browserclaw"):
            with mock.patch.dict(
                os.environ,
                PRODUCTS=product,
                RESOURCE_MODE="published",
                DIRECT_DISPATCH="false",
            ):
                main()
        self.head.assert_not_called()

    def test_direct_universal_checks_exact_objects_and_tracked_reporter(self):
        manifest = render_update_manifest(
            {"agent": "1.0.0.0", "browserclaw": "2.0.0.0", "bugreporter": "8.0.0.0"}
        )
        with mock.patch("pathlib.Path.read_text", return_value=manifest):
            main()
        self.assertEqual(
            {call.args[0] for call in self.head.call_args_list},
            {
                "https://cdn.browseros.com/artifacts/server/1.2.3/browseros-server-resources-darwin-arm64.zip",
                "https://cdn.browseros.com/artifacts/server/1.2.3/browseros-server-resources-darwin-x64.zip",
                "https://cdn.browseros.com/app-onboard/prod-resources/3.4.5/browseros-app-onboard-resources.zip",
                "https://cdn.browseros.com/extensions/agent-2.3.4.5.crx",
                "https://cdn.browseros.com/extensions/bugreporter-8.0.0.0.crx",
            },
        )

    def test_missing_object_or_invalid_manifest_blocks_the_plan(self):
        with mock.patch("pathlib.Path.read_text", return_value="<gupdate/>"):
            with self.assertRaises(ValueError):
                main()
        self.head.assert_not_called()
        for status, size in ((404, "123"), (302, "123"), (200, "0")):
            self.head.return_value.status_code = status
            self.head.return_value.headers["Content-Length"] = size
            with self.subTest(status=status), self.assertRaises(RuntimeError):
                main()
