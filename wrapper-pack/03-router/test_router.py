"""Smoke tests for 03-router: read_slice routing/slicing with fakes,
fetch_docs rendering with a FAKE transport (monkeypatched fetch — no
network), discover.py routing helpers with monkeypatched fetch.

Run: python3 -m unittest test_router -v   (from this directory)
"""
import argparse
import io
import json
import unittest
import urllib.parse
from contextlib import redirect_stdout

import discover
import fetch_docs
from read_slice import (
    coverage_note,
    grep_local,
    read_all_slices,
    route_url,
    slice_text,
)


def large_text(target=600 * 1024):
    parts, total, i = [], 0, 0
    while total < target:
        block = f"BLOCK {i:05d} " + ("x" * 80) + "\n"
        if i % 97 == 0:
            block += "NEEDLE31 marker\n"
        parts.append(block)
        total += len(block)
        i += 1
    return "".join(parts)[:target]


class RouteTest(unittest.TestCase):
    def test_github_routes_to_api_raw_never_rendered(self):
        cases = {
            "https://github.com/Dokploy/dokploy/releases": "github-api",
            "https://github.com/Dokploy/dokploy/blob/main/LICENSE": "github-raw",
            "https://github.com/foo/bar/issues/42": "github-api",
            "https://github.com/foo/bar": "github-api",
        }
        for url, channel in cases.items():
            hint = route_url(url)
            self.assertEqual(hint.channel, channel, url)
            self.assertEqual(hint.tool, "fetch_docs.py", url)

    def test_docs_routes_to_md_mirror(self):
        hint = route_url("https://dokploy.com/docs/core")
        self.assertEqual(hint.channel, "md-mirror")

    def test_bulk_lists_route_to_local_download(self):
        for url in ("https://example.com/sitemap.xml",
                    "https://example.com/docs/llms-full.txt",
                    "https://example.com/llms.txt"):
            self.assertEqual(route_url(url).channel, "download-locally", url)

    def test_interactive_unknown_routes_to_neo_sliced(self):
        hint = route_url("https://app.example.com/dashboard/home")
        self.assertEqual(hint.channel, "neo-sliced-read")


class SliceTest(unittest.TestCase):
    def test_slices_reconstruct_exactly_and_flag_truncation(self):
        text = large_text()
        self.assertEqual(len(text), 600 * 1024)
        first = slice_text(text, offset=0, limit=1000)
        self.assertTrue(first.truncated)
        self.assertEqual(first.total_length, 600 * 1024)
        rebuilt = "".join(s.content for s in read_all_slices(text, slice_size=65_536))
        self.assertEqual(rebuilt, text)

    def test_default_limit_is_loud_not_a_dump(self):
        text = large_text()
        sl = slice_text(text)  # default limit 30_000
        self.assertEqual(len(sl.content), 30_000)
        self.assertTrue(sl.truncated)
        self.assertIn("TRUNCATED", sl.coverage())

    def test_eof_slice(self):
        sl = slice_text("abc", offset=0, limit=10)
        self.assertTrue(sl.eof)
        self.assertFalse(sl.truncated)
        self.assertEqual(sl.next_offset, 3)
        self.assertEqual(coverage_note(read_upto=3, total=3),
                         "read 3 of 3 chars (100.0%)")

    def test_grep_local_offsets_exact(self):
        text = large_text()
        got = grep_local(text, "NEEDLE31")
        self.assertEqual(got["count"], text.count("NEEDLE31"))
        self.assertEqual(got["total_length"], len(text))
        first = got["matches"][0]
        self.assertEqual(text[first:first + 8], "NEEDLE31")

    def test_bad_inputs_raise(self):
        with self.assertRaises(ValueError):
            slice_text("x", offset=-1)
        with self.assertRaises(ValueError):
            grep_local("x", "")


class FakeFetchDocsTest(unittest.TestCase):
    """fetch_docs.resolve() against a monkeypatched fetch() — no network."""

    def setUp(self):
        self._real_fetch = fetch_docs.fetch

    def tearDown(self):
        fetch_docs.fetch = self._real_fetch

    def _fake(self, table):
        def fetch(url, timeout, max_bytes, ua):
            hit = table.get(url)
            if hit is None:
                return fetch_docs.FetchResult(False, 404, url, "", "", 1, "HTTP 404")
            body, ctype = hit
            return fetch_docs.FetchResult(True, 200, url, body, ctype, 1, "")
        fetch_docs.fetch = fetch

    def test_github_repo_exact_stars_via_api_ft(self):
        repo_url = "https://api.github.com/repos/Dokploy/dokploy"
        payload = {"full_name": "Dokploy/dokploy", "stargazers_count": 12345,
                   "forks_count": 999, "open_issues_count": 7,
                   "default_branch": "main", "language": "TypeScript",
                   "license": {"spdx_id": "Apache-2.0"},
                   "html_url": "https://github.com/Dokploy/dokploy"}
        self._fake({repo_url: (json.dumps(payload), "application/json")})
        entry = fetch_docs.resolve("https://github.com/Dokploy/dokploy", 5, 10 ** 6, "test")
        self.assertTrue(entry["ok"], entry)
        self.assertEqual(entry["method"], "github-api")
        self.assertIn("Stars (exact):** 12345", entry["output_text"])
        self.assertFalse(entry["degraded"])

    def test_md_mirror_preferred_over_html(self):
        src = "https://example.com/docs/guide"
        self._fake({src + ".md": ("# Guide\n\nhello fast path\n", "text/markdown")})
        entry = fetch_docs.resolve(src, 5, 10 ** 6, "test")
        self.assertTrue(entry["ok"], entry)
        self.assertEqual(entry["method"], "md-mirror")
        self.assertIn("hello fast path", entry["output_text"])

    def test_spa_shell_md_attempt_rejected_html_fallback(self):
        src = "https://spa.example.com/app"
        shell = "<!doctype html><html><head><title>App</title></head><body>hi</body></html>"
        self._fake({src + ".md": (shell, "text/html")})
        # llms candidates default to 404 in _fake; source serves HTML w/ text
        table = {src: ("<html><head><title>T</title></head><body><p>body text</p></body></html>",
                       "text/html")}
        def fetch(url, timeout, max_bytes, ua):
            if url == src + ".md":
                return fetch_docs.FetchResult(True, 200, url, shell, "text/html", 1, "")
            if url in table:
                body, ctype = table[url]
                return fetch_docs.FetchResult(True, 200, url, body, ctype, 1, "")
            return fetch_docs.FetchResult(False, 404, url, "", "", 1, "HTTP 404")
        fetch_docs.fetch = fetch
        entry = fetch_docs.resolve(src, 5, 10 ** 6, "test")
        self.assertTrue(entry["ok"], entry)
        self.assertEqual(entry["method"], "html-text")
        self.assertIn("body text", entry["output_text"])


class DiscoverFakeTest(unittest.TestCase):
    """discover.py with monkeypatched fetch — no network."""
    def setUp(self):
        self._real_fetch = discover.fetch
        self._real_jget = discover.jget

    def tearDown(self):
        discover.fetch = self._real_fetch
        discover.jget = self._real_jget

    def test_hn_search_via_fake_algolia_json(self):
        def fake_fetch(url, headers=None, data=None, method=None):
            self.assertIn("hn.algolia.com", url)
            body = json.dumps({"nbHits": 1, "hits": [
                {"points": 42, "num_comments": 3, "title": "Coolify thread",
                 "objectID": "123", "url": "https://example.com/x",
                 "created_at": "2026-12-12T00:00:00Z"}]}).encode()
            return 200, {"x": "y"}, body
        discover.fetch = fake_fetch
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = discover.cmd_hn(argparse.Namespace(
                query="coolify", by_date=False, comments=False, limit=10))
        self.assertEqual(rc, 0)
        self.assertIn("Coolify thread", buf.getvalue())

    def test_reddit_without_oauth_returns_compliant_guidance_exit3(self):
        import os
        saved = {k: os.environ.pop(k, None)
                 for k in ("REDDIT_CLIENT_ID", "REDDIT_CLIENT_SECRET")}
        try:
            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = discover.cmd_reddit(argparse.Namespace(query="dokploy", limit=5))
            self.assertEqual(rc, 3)  # auth-required exit, no network attempted
            self.assertIn("websearch", buf.getvalue())
        finally:
            for k, v in saved.items():
                if v is not None:
                    os.environ[k] = v

    def test_github_code_search_401_maps_to_auth_exit3(self):
        def fake_fetch(url, headers=None, data=None, method=None):
            return 401, {}, json.dumps({"message": "Bad credentials"}).encode()
        discover.fetch = fake_fetch
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = discover.cmd_gh(argparse.Namespace(
                kind="code", query="dokploy swarm", repo=None, limit=5))
        self.assertEqual(rc, 3)
        self.assertIn("GITHUB_TOKEN", buf.getvalue())


if __name__ == "__main__":
    unittest.main()
