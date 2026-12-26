"""Run in a separate, unprivileged container sharing the target's loopback interface."""

import base64
import http.server
import json
import re
import threading
import time
import urllib.request
import uuid

from accept_client import call_run, connect, host_raw
from efficiency_orders import (
    CLOSE,
    FOLLOW,
    MIX,
    OPEN,
    PICTURE,
    PORT,
    SIZES,
    SUBMIT,
    pages,
    pixels,
    require,
    sha,
)

SOCKET, TOKEN = "/run/neo/host.sock", "/token"
ORIGIN = "http://127.0.0.1:9010"
PAGES = pages()


class Orders(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = PAGES.get(self.path)
        self.send_response(200 if body else 404)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body or b"")))
        self.end_headers()
        if body:
            self.wfile.write(body)

    def log_message(self, *_args):
        pass


def read(path):
    reply = host_raw(SOCKET, TOKEN, "/v1/" + path)
    require(isinstance(reply, tuple) and reply[0] == 200, f"host read failed: {path}")
    return reply[2]


def ref(snapshot, label):
    match = re.search(re.escape(label) + r".*?\[ref=(e\d+)\]", snapshot)
    require(match, f"missing {label} ref: {snapshot[:220]}")
    return match[1]


def verify(step, value, size, code):
    """Check browser results before replacing generated identifiers with stable facts."""
    if step == "open":
        require(
            value["title"] == f"Orders {size}" and value["path"] == f"/orders/{size}", "wrong orders title"
        )
        return ref(value["snapshot"], 'textbox "Order code"'), ref(value["snapshot"], 'button "Submit order"')
    elif step == "submit":
        require(
            value["input"] == value["submitted"] == code
            and value["clicks"] == 1
            and value["status"] == "Submitted " + code,
            "wrong submission",
        )
        require(
            value["delta"].startswith("# changes") and "Submitted " + code in value["delta"],
            f"wrong snapshot delta: {value['delta'][:350]}",
        )
    elif step == "detail":
        require(
            value["title"] == f"Details {size}"
            and value["depot"] == "Oakland-731"
            and "Details " + str(size) in value["snapshot"],
            "wrong detail or frame",
        )
        require(
            value["extract"]
            == {
                "rows": size,
                "last": f"Order {size:04}",
                "visible": True,
                "sum": {20: 22390, 500: 2499750}[size],
            },
            "wrong extract or scroll",
        )
    elif step == "picture":
        require(value["viewport"] == [1600, 913], "unexpected browser viewport")
    elif step == "close":
        require(value["remaining"] == [], "task still has tabs")


def emit(**data):
    print(json.dumps(data, separators=(",", ":")), flush=True)


class Driver:
    """One MCP session. Only the out-of-band replay may reuse a request or run."""

    host_reads = 0

    def __init__(self):
        self.client = connect(ORIGIN + "/mcp")
        require([t["name"] for t in self.client.tools()] == ["run"], "expected only run")
        self.seen = set()

    def host(self, path):
        self.host_reads += 1
        return read(path)

    def inventory(self):
        return sorted(t["tabId"] for t in json.loads(self.host("tabs"))["items"])

    def turn(self, task, step, script, *, error=False, no_page=False):
        ids = {"taskId": task, "requestId": uuid.uuid4().hex}
        start = time.monotonic_ns()
        result = call_run(self.client, script, ids, text_limit=None)
        replied = time.monotonic_ns()
        meta = result["meta"]
        run = meta["id"]
        require(run and run not in self.seen, "reused run")
        self.seen.add(run)
        # host_raw's 20 s socket timeout also fails a stalled long poll. Never retry a turn.
        raw = self.host(f"runs/{run}?wait=60&fields=summary")
        drained = time.monotonic_ns()
        trace = json.loads(raw)
        require(
            trace["id"] == run
            and trace["complete"]
            and not trace.get("traceGaps")
            and trace["taskId"] == task
            and trace["requestId"] == ids["requestId"],
            f"incomplete or unrelated trace: {run}",
        )
        require(
            meta["status"] == trace["status"] == ("error" if error else "ok")
            and result["isError"] == error
            and meta["tabsScope"] == "task"
            and not meta["unknown"]
            and meta["effects"] in ("none", "done"),
            f"{step}: {meta} {result['text'][:200]}",
        )
        ops = trace["operations"]
        visible = [op["name"] for op in ops if not op["internal"]]
        shots = [op["id"] for op in ops if op["hasScreenshot"]]
        require(trace["operationCount"] == len(ops), "partial trace")
        if not error:
            require(
                bool(visible) != no_page and all(op["outcome"] == "ok" for op in ops if not op["internal"]),
                f"{step}: failed operation {visible}",
            )
            require(
                json.loads(result["text"].split("\n", 1)[0]) == result["value"]["value"]
                and "[not awaited]" not in result["text"],
                f"{step}: text and structured results differ",
            )
        record = dict(
            step=step,
            run=run,
            request=ids["requestId"],
            task=task,
            start_ns=start,
            mcp_ns=replied - start,
            drain_ns=drained - replied,
            effects=meta["effects"],
            ops=visible,
            pictures=len(shots),
            pictured=[op["name"] for op in ops if op["hasScreenshot"]],
            internal=len(ops) - len(visible),
            text_bytes=len(result["text"].encode()),
            trace_bytes=len(raw),
            result_bytes=len(json.dumps(result["value"], separators=(",", ":")).encode()),
            script_sha=sha(script.encode()),
        )
        if error:
            return result["value"]["error"]
        return result["value"]["value"], record, shots

    def workflow(self, index, size, controls=False, *, task=None):
        first_read = self.host_reads
        before = self.inventory()
        task, code = task or uuid.uuid4().hex, f"B731-{index:02}-{size}"
        records = []
        tab = None

        def run(step, script):
            nonlocal tab
            # Charge the two inventory reads to open and close. Warmup controls
            # run between turns, outside these per-turn verification counts.
            start_reads = first_read if step == "open" else self.host_reads
            script = script.replace("ROWS", str(size))
            value, record, shots = self.turn(task, step, script)
            if tab is None:
                tab = value["tab"]
                require(tab and tab not in before, "expected a new tab")
            require(
                value.pop("tab") == tab and value.pop("task") == task,
                "task or tab changed",
            )
            refs = verify(step, value, size, code)
            if step == "picture":
                marker = value.pop("png")
                if marker["$neo"] == "blob":
                    png = self.host(f"runs/{record['run']}/blobs/{marker['id']}")
                    require(len(png) == marker["size"], "wrong blob length")
                else:
                    require(marker["$neo"] == "bytes", "expected PNG bytes")
                    png = base64.b64decode(marker["base64"], validate=True)
                pixels(png, size, *value["viewport"])
                record.update(png_bytes=len(png), png_sha=sha(png), blob=marker["$neo"] == "blob")
            if step == "close":
                require(self.inventory() == before, "tab inventory changed")
            record["host_reads"] = self.host_reads - start_reads
            record["tab"] = tab
            record["facts"] = {
                k: sha(v.encode()) if k in ("snapshot", "delta") else v for k, v in value.items()
            }
            records.append(record)
            return refs, shots

        (field, button), shots = run("open", OPEN)
        submit = SUBMIT.replace("FIELD", field).replace("BUTTON", button).replace("CODE", code)
        run("submit", submit)
        if controls:
            records[-1]["controls"] = self.controls(task, tab, submit, records[-1], shots, code)
        run("detail", FOLLOW)
        if controls:
            stale = self.turn(
                task, "stale", f"await page.getByRef('{button}').click({{timeout:500}});", error=True
            )
            require(
                stale["code"] == "element_detached" and stale["delivery"] == "not_sent",
                "wrong stale ref failure",
            )
            records[-1]["stale"] = stale["code"]
        run("picture", PICTURE)
        run("close", CLOSE)
        return records

    def controls(self, task, tab, script, record, shots, code):
        replay = call_run(
            self.client, script, {"taskId": task, "requestId": record["request"]}, text_limit=None
        )
        require(
            replay["meta"]["id"] == record["run"]
            and not replay["isError"]
            and replay["value"]["value"]["submitted"] == code,
            "replay changed run",
        )
        clicks, _, _ = self.turn(task, "replay", "return await page.evaluate(()=>clicks);")
        require(clicks == 1, "repeated write")
        other, _, _ = self.turn(
            uuid.uuid4().hex,
            "isolate",
            "await page.goto('data:text/html,isolated'); const tabs=context.pages().map(p=>p.tabId); await page.close(); return tabs;",
        )
        require(len(other) == 1 and tab not in other, "other task can see the tab")
        return dict(
            replay_id=replay["meta"]["id"], clicks=clicks, isolated=other,
            **self.trace_evidence(record["run"], shots, code),
        )

    def trace_evidence(self, run, shots, code):
        full = json.loads(self.host("runs/" + run))
        require(
            code in full["code"] and code in json.dumps(full["result"]),
            "trace values absent",
        )
        jpeg = self.host("operations/" + shots[0] + "/screenshot")
        require(
            jpeg.startswith(b"\xff\xd8\xff") and jpeg.endswith(b"\xff\xd9") and len(jpeg) > 1000,
            "missing recorded JPEG",
        )
        return dict(jpeg_bytes=len(jpeg), values=True)


def main():
    with http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Orders) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        with urllib.request.urlopen(ORIGIN + "/system/ready", timeout=5) as response:
            require(response.status == 200, "not ready")
        settings = json.loads(read("settings"))["settings"]
        require(
            settings["trace"]["values"] == "on"
            and settings["trace"]["screenshots"] == "perOperation"
            and settings["tabs"]["scope"] == "task",
            "unexpected settings",
        )
        driver = Driver()
        emit(settings=settings)
        for i, size in enumerate(SIZES + MIX):
            require(input() == "start", "lost sampler")
            turns = driver.workflow(i, size, controls=i == 0)
            emit(index=i, size=size, turns=turns)
        require(input() == "audit", "missing audit handshake")
        metrics = read("metrics").decode()
        crashes = [
            float(s.split()[1]) for s in metrics.splitlines() if s.startswith("neo_renderer_crashes_total ")
        ]
        require(len(crashes) == 1, "missing renderer crash counter")
        emit(crashes=crashes[0], distinct_runs=len(driver.seen))
        require(input() == "finish", "missing end handshake")


if __name__ == "__main__":
    main()
