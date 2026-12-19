"""Frozen loopback orders pages and the five MCP turns that operate on them."""

import hashlib
import struct
import zlib

SIZES = (20, 500)
MIX = SIZES * 5
PORT = 18731
SEED = 731
FRAME = b'<input aria-label="Depot" value="Oakland-731" readonly>'
START = """<!doctype html><meta charset=utf-8><title>Orders ROWS</title>
<h1>Orders ROWS</h1><form><input aria-label="Order code"><button>Submit order</button></form>
<p role=status>Waiting for order</p><a href="/detail/ROWS">Order details</a>
<script>
let clicks=0;
document.querySelector('button').onclick=e=>{if(e.isTrusted) clicks++};
document.querySelector('form').onsubmit=e=>{
  e.preventDefault();
  const code=document.querySelector('input').value;
  document.querySelector('[role=status]').textContent='Submitted '+code;
  document.querySelector('#submitted').textContent=code;
};
</script><div id=submitted></div>"""
DETAIL = """<!doctype html><meta charset=utf-8><title>Details ROWS</title>
<style>li{height:55px} i{position:fixed;top:0;width:50px;height:32px;z-index:2}</style>
<i style="left:0;background:#175bd7"></i><i style="left:50px;background:COLOR"></i>
<h1>Details ROWS</h1><iframe src="/depot"></iframe>"""

OPEN = """await page.goto('http://127.0.0.1:18731/orders/ROWS');
return {tab:page.tabId, task:page.taskId, title:await page.title(),
        snapshot:await page.ariaSnapshot(), path:await page.evaluate(()=>location.pathname)};"""
SUBMIT = """await page.getByRef('FIELD').fill('CODE');
await page.getByRef('BUTTON').click();
return {tab:page.tabId, task:page.taskId, input:await page.getByLabel('Order code').inputValue(),
        submitted:await page.locator('#submitted').textContent(),
        status:await page.getByRole('status').textContent(), delta:await page.ariaSnapshot({delta:true}),
        clicks:await page.evaluate(()=>clicks)};"""
FOLLOW = """await page.getByRole('link',{name:'Order details'}).click();
await page.waitForURL('**/detail/ROWS');
const depot=await page.frameLocator('iframe').getByLabel('Depot').inputValue();
await page.locator('li').last().scrollIntoViewIfNeeded();
return {tab:page.tabId, task:page.taskId, title:await page.title(), depot,
        snapshot:await page.ariaSnapshot(), extract:await page.evaluate(()=>{
          const rows=Array.from(document.querySelectorAll('li'));
          const last=rows.at(-1);
          const box=last.getBoundingClientRect();
          return {rows:rows.length, last:last.textContent,
            visible:scrollY>0 && box.top>=0 && box.bottom<=innerHeight,
            sum:rows.reduce((sum,row)=>sum+Number(row.dataset.cents),0)};
        })};"""
PICTURE = """return {tab:page.tabId, task:page.taskId,
        png:await page.screenshot({type:'png'}),
        viewport:await page.evaluate(()=>[innerWidth,innerHeight])};"""
CLOSE = """const tab=page.tabId, task=page.taskId;
await page.close();
return {tab,task, remaining:context.pages().map(p=>p.tabId)};"""
# A final page.evaluate records the last browser fact on the same operation as its
# automatic picture. Otherwise a pending shot can absorb the run-end capture.
OPERATIONS = {
    "open": "page.goto context.newPage page.title page.ariaSnapshot page.evaluate",
    "submit": "locator.fill locator.click locator.inputValue locator.textContent locator.textContent page.ariaSnapshot page.evaluate",
    "detail": "locator.click page.waitForURL locator.inputValue locator.scrollIntoViewIfNeeded page.title page.ariaSnapshot page.evaluate",
    "picture": "page.screenshot page.evaluate",
    "close": "page.close",
}
PICTURES = {
    "open": ["page.goto", "page.evaluate"],
    "submit": ["locator.fill", "locator.click", "page.evaluate"],
    "detail": ["locator.click", "page.evaluate"],
    "picture": ["page.evaluate"],
    "close": [],
}
STEPS = tuple(OPERATIONS)


def require(ok, message):
    if not ok:
        raise ValueError(message)


def pages():
    result = {"/depot": FRAME}
    for size in SIZES:
        rows = "".join(
            f'<li data-cents="{(i * 37 + SEED) % 10000}"><a href="/detail/{size}#row{i}">Order {i:04}</a></li>'
            for i in range(1, size + 1)
        )
        for path, html in (("orders", START), ("detail", DETAIL)):
            html = html.replace("ROWS", str(size)).replace("COLOR", "#fa8711" if size == 20 else "#2bb264")
            result[f"/{path}/{size}"] = f"{html}<ol>{rows}</ol>".encode()
    return result


def sha(data):
    return hashlib.sha256(data).hexdigest()


def pixels(png, size, width, height):
    """Check Chromium's RGB or RGBA PNG and unfilter the rows through the two fixed swatches."""
    require(png[:8] == b"\x89PNG\r\n\x1a\n", "bad PNG header")
    pos, compressed = 8, bytearray()
    while pos < len(png):
        length, kind = struct.unpack_from(">I4s", png, pos)
        end = pos + 8 + length
        body = png[pos + 8 : end]
        require(zlib.crc32(png[pos + 4 : end]) == struct.unpack_from(">I", png, end)[0], "bad PNG CRC")
        if kind == b"IHDR":
            w, h, depth, color, comp, coding, interlace = struct.unpack(">IIBBBBB", body)
            require(
                (w, h) == (width, height) and (depth, comp, coding, interlace) == (8, 0, 0, 0),
                "wrong PNG dimensions or format",
            )
            channels = {2: 3, 6: 4}[color]
        if kind == b"IDAT":
            compressed.extend(body)
        pos = end + 4
    stride = width * channels
    raw = zlib.decompress(compressed)
    require(kind == b"IEND" and len(raw) == height * (stride + 1), "incomplete PNG")
    previous = bytearray(100 * channels)
    for y in range(24):
        offset = y * (stride + 1)
        mode = raw[offset]
        row = bytearray(raw[offset + 1 : offset + 1 + len(previous)])
        for i, byte in enumerate(row):
            a = row[i - channels] if i >= channels else 0
            b = previous[i]
            c = previous[i - channels] if i >= channels else 0
            if mode == 4:
                p = a + b - c
                predict = min((a, b, c), key=lambda v: abs(p - v))
            else:
                predict = (0, a, b, (a + b) // 2)[mode]
            row[i] = (byte + predict) & 255
        if y in (8, 16, 23):
            for x in (10, 25, 40, 60, 75, 90):
                want = "175bd7" if x < 50 else ("fa8711" if size == 20 else "2bb264")
                require(row[x * channels : x * channels + 3].hex() == want, f"wrong pixel at {x},{y}")
        previous = row
