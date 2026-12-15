"""Drive unscored controls on the same loopback fixture and MCP session as the orders benchmark."""

import http.server
import json
import sys
import threading
import urllib.request
import uuid

from accept_client import host_raw
from efficiency_client import ORIGIN, SOCKET, TOKEN, Driver, Orders, emit, read
from efficiency_orders import MIX, PORT, SIZES, require

FEATURES = ("default", "screenshots-off", "values-off", "viewer-off")
MICRO = ("scalar", "tab", "1k", "32k", "128k")
MEMORY = ("fresh", "reuse", "four-tabs")
TRACE = {"screenshots-off": "screenshots", "values-off": "values"}
BATCHES = 5
CALLS = 50


def configure(mode):
    before = json.loads(read("settings"))["settings"]
    require(
        before["trace"]["screenshots"] == "perOperation"
        and before["trace"]["values"] == "on"
        and before["tabs"]["scope"] == "task",
        "unexpected defaults",
    )
    if mode in TRACE:
        patch = {"trace": {TRACE[mode]: "off"}}
        status, _, _ = host_raw(SOCKET, TOKEN, "/v1/settings", "PATCH", json.dumps(patch).encode())
        require(status == 200, "settings patch failed")
        before["trace"].update(patch["trace"])
    require(json.loads(read("settings"))["settings"] == before, "unexpected settings change")
    return before


def check_micro_turn(mode, turn):
    require(
        turn["step"] == mode
        and turn["effects"] == "none"
        and turn["ops"] == (["page.title"] if mode == "tab" else [])
        and turn["pictures"] == int(mode == "tab")
        and turn["host_reads"] == 1,
        "unexpected work in read-only control",
    )


class DiagnosticDriver(Driver):
    """Run unscored controls and pause before each memory batch closes its last tab.

    After the picture trace drains, the sampler measures memory with the tab still open.
    The extra inventory read belongs to that close turn.
    """

    def __init__(self, mode):
        super().__init__()
        self.mode = mode
        self.pause_before_final_close = False

    def turn(self, task, step, script, **kwargs):
        if self.pause_before_final_close and step == "close":
            emit(drained=True, tabs=self.inventory())
            require(input() == "continue", "lost pre-close marker")
        return super().turn(task, step, script, **kwargs)

    def trace_evidence(self, run, shots, code):
        full = json.loads(read("runs/" + run))
        values = self.mode != "values-off"
        if values:
            require(code in full["code"] and code in json.dumps(full["result"]), "missing trace values")
        else:
            for item in [full, *full["operations"]]:
                require(
                    item.get("values") == "off" and not {"code", "args", "result"}.intersection(item),
                    "trace values still present",
                )
        jpeg = b""
        if self.mode == "screenshots-off":
            require(not shots, "unexpected automatic picture")
        else:
            jpeg = read("operations/" + shots[0] + "/screenshot")
            require(
                jpeg.startswith(b"\xff\xd8\xff") and jpeg.endswith(b"\xff\xd9") and len(jpeg) > 1000,
                "missing recorded JPEG",
            )
        return dict(values=values, jpeg_bytes=len(jpeg), full_bytes=len(json.dumps(full).encode()))

    def park(self, count):
        parked = {}
        for _ in range(count):
            task = uuid.uuid4().hex
            tab, _, _ = self.turn(
                task, "park", f"await page.goto('http://127.0.0.1:{PORT}/orders/20'); return page.tabId;"
            )
            parked[task] = tab
        return parked

    def micro(self, parked):
        task = uuid.uuid4().hex
        if self.mode == "tab":
            task, tab = next(iter(parked.items()))
            script, expected = "return [page.tabId,await page.title()];", [tab, "Orders 20"]
        elif self.mode == "scalar":
            script, expected = "return 731;", 731
        else:
            length = int(self.mode[:-1]) * 1024
            script, expected = f"return 'x'.repeat({length});", "x" * length
        records = []
        for _ in range(CALLS):
            before = self.host_reads
            result, record, _ = self.turn(task, self.mode, script, no_page=self.mode != "tab")
            record["host_reads"] = self.host_reads - before
            require(result == expected, "wrong micro result")
            check_micro_turn(self.mode, record)
            records.append(record)
        return records


def drive(mode):
    with urllib.request.urlopen(ORIGIN + "/system/ready", timeout=5) as response:
        require(response.status == 200, "not ready")
    settings = configure(mode)
    driver = DiagnosticDriver(mode)
    emit(settings=settings)
    initial = driver.inventory()
    for index, size in enumerate(SIZES):
        require(input() == "start", "lost warmup")
        emit(index=index, size=size, turns=driver.workflow(index, size, controls=index == 0))
    require(input() == "prepare", "missing setup")
    parked = driver.park({"tab": 1, "four-tabs": 4}.get(mode, 0))
    inventory = driver.inventory()
    require(inventory == sorted(initial + list(parked.values())), "wrong parked tabs")
    emit(parked=parked, tabs=inventory)
    measured = []
    fixed = uuid.uuid4().hex if mode == "reuse" else None
    if mode in MICRO:
        require(input() == "start", "missing micro handshake")
        measured = driver.micro(parked)
        emit(turns=measured)
    else:
        for batch in range(BATCHES if mode in MEMORY else 1):
            for i, size in enumerate(MIX, len(SIZES)):
                require(input() == "start", "missing workflow handshake")
                driver.pause_before_final_close = mode in MEMORY and i == len(SIZES) + len(MIX) - 1
                turns = driver.workflow(i, size, task=fixed)
                measured.extend(turns)
                emit(batch=batch, index=i, size=size, turns=turns)
    require(input() == "cleanup", "missing cleanup")
    require(driver.inventory() == inventory, "inventory changed")
    for task, tab in parked.items():
        closed, _, _ = driver.turn(task, "unpark", "const id=page.tabId; await page.close(); return id;")
        require(closed == tab, "closed wrong tab")
    require(driver.inventory() == initial, "leaked tabs")
    emit(tabs=initial)
    require(input() == "audit", "missing audit")
    require(settings == json.loads(read("settings"))["settings"], "settings changed during trial")
    metrics = read("metrics").decode()
    crashes = [
        float(s.split()[1]) for s in metrics.splitlines() if s.startswith("neo_renderer_crashes_total ")
    ]
    require(crashes == [0], "missing or nonzero renderer crash counter")
    full_bytes = 0
    for t in measured:
        raw = read("runs/" + t["run"])
        full = json.loads(raw)
        require(full["id"] == t["run"] and full["complete"], "missing full trace")
        require((full.get("values") == "off") == (mode == "values-off"), "wrong trace policy")
        full_bytes += len(raw)
    emit(crashes=0, distinct_runs=len(driver.seen), full_bytes=full_bytes)
    require(input() == "finish", "missing finish")


if __name__ == "__main__":
    with http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Orders) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        drive(sys.argv[1])
